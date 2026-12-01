//! Disposable native vector projection. A revision becomes queryable only after all its chunks commit.
use super::config::Space;
use brains_domain::{
    DomainError, DomainResult,
    semantic_status::{BuildWait, GenerationPhase, GenerationStatus},
};
use brains_ports::{
    StoredHead,
    semantic::{SemanticCandidate, SemanticCandidates},
};
use futures::executor::block_on;
use std::{collections::BTreeMap, path::Path};
use turso::{Connection, IntoParams, Row, params};

#[derive(Clone, Debug)]
pub enum State {
    AwaitingReindex,
    Building(Option<BuildWait>),
    Validating,
    Active,
    Rejected(String),
}
impl State {
    pub const AWAITING: &'static str = "awaiting_reindex";
    pub const REINDEX_MESSAGE: &'static str =
        "semantic indexing awaits an explicit reindex after native migration";

    pub fn phase(&self) -> GenerationPhase {
        match self {
            Self::Building(_) | Self::AwaitingReindex => GenerationPhase::Building,
            Self::Validating => GenerationPhase::Validating,
            Self::Active => GenerationPhase::Active,
            Self::Rejected(_) => GenerationPhase::Rejected,
        }
    }
    fn decode(phase: String, detail: Option<String>) -> DomainResult<Self> {
        if phase == Self::AWAITING {
            return Ok(Self::AwaitingReindex);
        }
        let phase = serde_json::from_value(serde_json::Value::String(phase))
            .map_err(|_| super::provider::unavailable("invalid stored generation phase"))?;
        Ok(match phase {
            GenerationPhase::Active => Self::Active,
            GenerationPhase::Validating => Self::Validating,
            GenerationPhase::Rejected => Self::Rejected(
                detail.ok_or_else(|| super::provider::unavailable("missing rejection reason"))?,
            ),
            GenerationPhase::Building => Self::Building(
                detail
                    .map(|w| serde_json::from_str(&w))
                    .transpose()
                    .map_err(|_| super::provider::unavailable("invalid stored build wait"))?,
            ),
        })
    }
}
#[derive(Clone)]
pub struct Generation {
    pub id: i64,
    pub space: Space,
    pub state: State,
    pub active_health: Option<String>,
    pub echoed_model: Option<String>,
}
pub struct Store {
    conn: Connection,
    _database: turso::Database,
}

fn db(e: turso::Error) -> DomainError {
    DomainError::IndexUnavailable(format!("native semantic projection: {e}"))
}
fn run(c: &Connection, sql: &str, p: impl IntoParams) -> DomainResult<u64> {
    block_on(c.execute(sql, p)).map_err(db)
}
fn rows<T>(
    c: &Connection,
    sql: &str,
    p: impl IntoParams,
    read: impl Fn(&Row) -> turso::Result<T>,
) -> DomainResult<Vec<T>> {
    block_on(async {
        let mut rows = c.query(sql, p).await?;
        let mut result = Vec::new();
        while let Some(r) = rows.next().await? {
            result.push(read(&r)?);
        }
        Ok(result)
    })
    .map_err(db)
}
fn transaction<T>(
    conn: &Connection,
    operation: impl FnOnce(&Connection) -> DomainResult<T>,
) -> DomainResult<T> {
    let tx = block_on(turso::transaction::Transaction::new_unchecked(
        conn,
        turso::transaction::TransactionBehavior::Immediate,
    ))
    .map_err(db)?;
    match operation(&tx) {
        Ok(value) => {
            block_on(tx.commit()).map_err(db)?;
            Ok(value)
        }
        Err(error) => {
            block_on(tx.rollback()).map_err(db)?;
            Err(error)
        }
    }
}
fn replace(c: &Connection, id: i64, path: &str, revision: Option<&str>) -> DomainResult<()> {
    run(
        c,
        "DELETE FROM chunks WHERE space=?1 AND path=?2",
        params![id, path],
    )?;
    run(
        c,
        "DELETE FROM items WHERE space=?1 AND path=?2",
        params![id, path],
    )?;
    if let Some(rev) = revision {
        run(
            c,
            "INSERT INTO items(space,path,revision,ready) VALUES (?1,?2,?3,0)",
            params![id, path, rev],
        )?;
    }
    Ok(())
}
impl Store {
    pub fn open(file: &Path) -> DomainResult<Self> {
        let path = file
            .to_str()
            .ok_or_else(|| DomainError::InvalidArgument("semantic path must be UTF-8".into()))?;
        let database = block_on(turso::Builder::new_local(path).build()).map_err(db)?;
        let conn = database.connect().map_err(db)?;
        // The first native preview used one reason column for both active health and failure.
        let columns = rows(&conn, "PRAGMA table_info(generations)", (), |r| {
            r.get::<String>(1)
        })?;
        if columns.iter().any(|c| c == "reason") {
            transaction(&conn, |c| {
                block_on(c.execute_batch("DROP INDEX IF EXISTS one_active_generation; ALTER TABLE generations RENAME TO preview_generations; ALTER TABLE items ADD COLUMN skip_reason TEXT;")).map_err(db)?;
                block_on(c.execute_batch(include_str!("schema.sql"))).map_err(db)?;
                // Previously any failure was terminal. Re-admit old candidates for classification.
                block_on(c.execute_batch(
                    "INSERT INTO generations(id,identity,state,active_health)
                    SELECT id,identity,CASE WHEN state='failed' THEN 'building' ELSE state END,
                    CASE WHEN state='active' THEN NULLIF(reason,'') END FROM preview_generations;
                    DROP TABLE preview_generations;",
                ))
                .map_err(db)?;
                Ok(())
            })?;
        }
        block_on(conn.execute_batch(include_str!("schema.sql"))).map_err(db)?;
        Ok(Self {
            conn,
            _database: database,
        })
    }

    /// Install the one initial generation state without interpreting copied credentials or model settings.
    pub fn await_reindex(&self) -> DomainResult<()> {
        run(
            &self.conn,
            "INSERT INTO generations(identity,state) VALUES ('',?1)",
            params![State::AWAITING],
        )?;
        Ok(())
    }

    pub fn target(&self, space: &Space) -> DomainResult<i64> {
        let key = serde_json::to_string(space).map_err(|e| DomainError::Internal(e.to_string()))?;
        transaction(&self.conn, |c| {
            // The operator may change models before activation. Keep the same paused
            // generation and bind it to the configured model only when the vault opens.
            run(
                c,
                "UPDATE generations SET identity=?1 WHERE state=?2 AND identity<>?1",
                params![key.as_str(), State::AWAITING],
            )?;
            run(
                c,
                "INSERT INTO generations(identity,state) VALUES (?1,?2) ON CONFLICT(identity) DO NOTHING",
                params![key.as_str(), GenerationPhase::Building.as_str()],
            )?;
            let id: i64 = rows(
                c,
                "SELECT id FROM generations WHERE identity=?1",
                params![key.as_str()],
                |r| r.get(0),
            )?
            .into_iter()
            .next()
            .ok_or_else(|| {
                DomainError::IndexUnavailable("semantic generation registration failed".into())
            })?;
            Self::prune(c, id)?;
            Ok(id)
        })
    }
    fn prune(c: &Connection, target: i64) -> DomainResult<()> {
        for old in rows(
            c,
            "SELECT id FROM generations WHERE id<>?1 AND state<>?2",
            params![target, GenerationPhase::Active.as_str()],
            |row| row.get::<i64>(0),
        )? {
            Self::discard(c, old)?;
        }
        Ok(())
    }

    pub fn prune_superseded(&self, target: i64) -> DomainResult<()> {
        transaction(&self.conn, |c| Self::prune(c, target))
    }

    fn discard(c: &Connection, id: i64) -> DomainResult<()> {
        run(c, "DELETE FROM chunks WHERE space=?1", params![id])?;
        run(c, "DELETE FROM items WHERE space=?1", params![id])?;
        run(c, "DELETE FROM generations WHERE id=?1", params![id])?;
        Ok(())
    }

    pub fn generations(&self, target: i64) -> DomainResult<Vec<Generation>> {
        let data = rows(
            &self.conn,
            "SELECT id,identity,state,detail,active_health,echoed_model FROM generations WHERE id=?1 OR state=?2 ORDER BY id=?1 DESC",
            params![target, GenerationPhase::Active.as_str()],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get::<String>(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )?;
        data.into_iter()
            .map(
                |(id, identity, phase, detail, active_health, echoed_model)| {
                    let space = serde_json::from_str(&identity).map_err(|_| {
                        super::provider::unavailable("invalid stored model identity")
                    })?;
                    Ok(Generation {
                        id,
                        space,
                        state: State::decode(phase, detail)?,
                        active_health,
                        echoed_model,
                    })
                },
            )
            .collect()
    }
    pub fn state(&self, id: i64, state: State) -> DomainResult<()> {
        let detail = match &state {
            State::Building(Some(wait)) => Some(
                serde_json::to_string(wait).map_err(|e| DomainError::Internal(e.to_string()))?,
            ),
            State::Rejected(why) => Some(why.clone()),
            _ => None,
        };
        run(
            &self.conn,
            "UPDATE generations SET state=?2,detail=?3 WHERE id=?1",
            params![
                id,
                if matches!(state, State::AwaitingReindex) {
                    State::AWAITING
                } else {
                    state.phase().as_str()
                },
                detail
            ],
        )?;
        Ok(())
    }
    pub fn active_health(&self, id: i64, reason: Option<&str>) -> DomainResult<()> {
        run(
            &self.conn,
            "UPDATE generations SET active_health=?2 WHERE id=?1 AND state=?3 AND active_health IS NOT ?2",
            params![id, reason, GenerationPhase::Active.as_str()],
        )?;
        Ok(())
    }
    pub fn echo(&self, id: i64, echo: Option<&str>) -> DomainResult<()> {
        if let Some(echo) = echo {
            run(
                &self.conn,
                "UPDATE generations SET echoed_model=?2 WHERE id=?1 AND echoed_model IS NOT ?2",
                params![id, echo],
            )?;
        }
        Ok(())
    }
    pub fn activate(&self, id: i64) -> DomainResult<()> {
        transaction(&self.conn, |c| {
            run(
                c,
                "UPDATE generations SET state=?2,detail=NULL,active_health=NULL WHERE state=?3 AND id<>?1",
                params![
                    id,
                    GenerationPhase::Building.as_str(),
                    GenerationPhase::Active.as_str()
                ],
            )?;
            if run(
                c,
                "UPDATE generations SET state=?2,detail=NULL,active_health=NULL WHERE id=?1 AND state=?3",
                params![
                    id,
                    GenerationPhase::Active.as_str(),
                    GenerationPhase::Validating.as_str()
                ],
            )? != 1
            {
                return Err(super::provider::unavailable(
                    "candidate generation changed during validation",
                ));
            }
            Ok(())
        })
    }

    /// Returns whether the exact revision was already fully indexed.
    pub fn queue(&self, id: i64, path: &str, rev: &str) -> DomainResult<bool> {
        let stored = rows(
            &self.conn,
            "SELECT revision,ready FROM items WHERE space=?1 AND path=?2",
            params![id, path],
            |r| Ok((r.get::<String>(0)?, r.get::<i64>(1)?)),
        )?;
        if let Some((current, ready)) = stored.first()
            && current == rev
        {
            return Ok(*ready != 0);
        }
        transaction(&self.conn, |c| replace(c, id, path, Some(rev)))?;
        Ok(false)
    }
    pub fn remove(&self, id: i64, path: &str) -> DomainResult<()> {
        transaction(&self.conn, |c| replace(c, id, path, None))
    }

    /// Reconcile an entire HEAD snapshot, including trash and files with no embeddable body.
    pub fn cover(&self, id: i64, heads: &[StoredHead]) -> DomainResult<bool> {
        let existing = rows(
            &self.conn,
            "SELECT path,revision,ready FROM items WHERE space=?1",
            params![id],
            |r| Ok((r.get::<String>(0)?, (r.get::<String>(1)?, r.get::<i64>(2)?))),
        )?;
        let mut known: BTreeMap<_, _> = existing.into_iter().collect();
        transaction(&self.conn, |c| {
            let mut complete = true;
            for head in heads {
                let path = &head.head.path;
                let rev = head.head.revision.as_str();
                match known.remove(path) {
                    Some((current, ready)) if current == rev => {
                        complete &= ready != 0;
                    }
                    _ => {
                        replace(c, id, path, Some(rev))?;
                        complete = false;
                    }
                }
            }
            for path in known.into_keys() {
                replace(c, id, &path, None)?;
            }
            Ok(complete)
        })
    }

    pub fn pending(&self, id: i64, limit: usize) -> DomainResult<Vec<String>> {
        rows(
            &self.conn,
            "SELECT path FROM items WHERE space=?1 AND ready=0 ORDER BY path LIMIT ?2",
            params![id, limit as i64],
            |r| r.get(0),
        )
    }
    pub fn ready(&self, id: i64, path: &str, rev: &str) -> DomainResult<()> {
        run(
            &self.conn,
            "UPDATE items SET ready=1 WHERE space=?1 AND path=?2 AND revision=?3",
            params![id, path, rev],
        )?;
        Ok(())
    }
    pub fn skip(&self, id: i64, path: &str, revision: &str, reason: &str) -> DomainResult<()> {
        transaction(&self.conn, |c| {
            let updated = run(
                c,
                "UPDATE items SET ready=2,skip_reason=?4 WHERE space=?1 AND path=?2 AND revision=?3 AND ready=0",
                params![id, path, revision, reason],
            )?;
            if updated != 0 {
                run(
                    c,
                    "DELETE FROM chunks WHERE space=?1 AND path=?2",
                    params![id, path],
                )?;
            }
            Ok(())
        })
    }
    pub fn skipped(
        &self,
        g: &Generation,
        limit: usize,
    ) -> DomainResult<Vec<brains_ports::semantic::SkippedRevision>> {
        rows(
            &self.conn,
            "SELECT path,revision,skip_reason FROM items WHERE space=?1 AND ready=2 ORDER BY path LIMIT ?2",
            params![g.id, limit as i64],
            |r| {
                Ok(brains_ports::semantic::SkippedRevision {
                    model_id: g.space.model.clone(),
                    path: r.get(0)?,
                    revision: r.get(1)?,
                    reason: r.get(2)?,
                })
            },
        )
    }
    pub fn resumed(&self, id: i64) -> DomainResult<()> {
        run(
            &self.conn,
            "UPDATE generations SET detail=NULL WHERE id=?1 AND state=?2 AND detail IS NOT NULL",
            params![id, GenerationPhase::Building.as_str()],
        )?;
        Ok(())
    }
    pub fn chunk_count(&self, id: i64, path: &str) -> DomainResult<usize> {
        let n = rows(
            &self.conn,
            "SELECT count(*) FROM chunks WHERE space=?1 AND path=?2",
            params![id, path],
            |r| r.get::<i64>(0),
        )?;
        Ok(n[0] as usize)
    }
    pub fn add_chunk(
        &self,
        id: i64,
        path: &str,
        revision: &str,
        ordinal: usize,
        vector: &[f32],
    ) -> DomainResult<bool> {
        let encoded =
            serde_json::to_string(vector).map_err(|e| DomainError::Internal(e.to_string()))?;
        let inserted = run(
            &self.conn,
            "INSERT INTO chunks(space,path,ordinal,embedding) SELECT ?1,?2,?3,vector32(?4) WHERE EXISTS(SELECT 1 FROM items WHERE space=?1 AND path=?2 AND revision=?5 AND ready=0)",
            params![id, path, ordinal as i64, encoded, revision],
        )?;
        Ok(inserted != 0)
    }
    pub fn nearest(
        &self,
        id: i64,
        vector: &[f32],
        limit: usize,
    ) -> DomainResult<SemanticCandidates> {
        let encoded =
            serde_json::to_string(vector).map_err(|e| DomainError::Internal(e.to_string()))?;
        let mut hits = rows(
            &self.conn,
            "SELECT i.revision, min(vector_distance_cos(c.embedding,vector32(?2))) AS distance
             FROM chunks c JOIN items i ON c.space=i.space AND c.path=i.path
             WHERE c.space=?1 AND i.ready=1
             GROUP BY i.revision ORDER BY distance ASC,i.revision ASC LIMIT ?3",
            params![id, encoded, (limit + 1) as i64],
            |row| {
                Ok(SemanticCandidate {
                    revision: row.get(0)?,
                    score: 1.0 - row.get::<f64>(1)?,
                })
            },
        )?;
        if hits.iter().any(|r| !r.score.is_finite()) {
            return Err(DomainError::IndexUnavailable(
                "nonfinite vector distance".into(),
            ));
        }
        let complete = hits.len() <= limit
            && rows(
                &self.conn,
                "SELECT 1 FROM items WHERE space=?1 AND ready IN (0,2) LIMIT 1",
                params![id],
                |r| r.get::<i64>(0),
            )?
            .is_empty();
        hits.truncate(limit);
        Ok(SemanticCandidates {
            items: hits,
            complete,
        })
    }
    pub fn has_vectors(&self, id: i64) -> DomainResult<bool> {
        Ok(!rows(
            &self.conn,
            "SELECT 1 FROM chunks WHERE space=?1 LIMIT 1",
            params![id],
            |r| r.get::<i64>(0),
        )?
        .is_empty())
    }
    pub fn status(&self, g: &Generation) -> DomainResult<GenerationStatus> {
        let mut status = GenerationStatus {
            model_id: g.space.model.clone(),
            phase: g.state.phase(),
            ready: 0,
            pending: 0,
            skipped: 0,
            waiting: match &g.state {
                State::Building(w) => w.clone(),
                State::AwaitingReindex => Some(BuildWait {
                    reason: brains_domain::semantic_status::WaitReason::Unavailable,
                    message: State::REINDEX_MESSAGE.into(),
                    retry_at_unix_seconds: None,
                }),
                _ => None,
            },
            rejection: match &g.state {
                State::Rejected(r) => Some(r.clone()),
                _ => None,
            },
            health_error: g.active_health.clone(),
            echoed_model: g.echoed_model.clone(),
        };
        for (kind, count) in rows(
            &self.conn,
            "SELECT ready,count(*) FROM items WHERE space=?1 GROUP BY ready",
            params![g.id],
            |r| Ok((r.get::<i64>(0)?, r.get::<i64>(1)? as u64)),
        )? {
            match kind {
                0 => status.pending = count,
                1 => status.ready = count,
                2 => status.skipped = count,
                _ => {
                    return Err(super::provider::unavailable(
                        "invalid stored projection item state",
                    ));
                }
            }
        }
        Ok(status)
    }
}
