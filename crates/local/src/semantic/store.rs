//! Disposable native vector projection. A revision becomes queryable only after all its chunks commit.
use super::config::Space;
use brains_domain::{DomainError, DomainResult};
use brains_ports::{
    StoredHead,
    semantic::{SemanticCandidate, SemanticCandidates},
};
use futures::executor::block_on;
use std::{collections::BTreeMap, path::Path};
use turso::{Connection, IntoParams, Row, params};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Building,
    Validating,
    Active,
    Failed(String),
}

pub struct Generation {
    pub id: i64,
    pub space: Space,
    pub state: State,
    pub last_error: String,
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
        block_on(conn.execute_batch(include_str!("schema.sql"))).map_err(db)?;
        Ok(Self {
            conn,
            _database: database,
        })
    }

    pub fn target(&self, space: &Space) -> DomainResult<i64> {
        let key = serde_json::to_string(space).map_err(|e| DomainError::Internal(e.to_string()))?;
        transaction(&self.conn, |c| {
            run(
                c,
                "INSERT INTO generations(identity,state) VALUES (?1,'building') ON CONFLICT(identity) DO NOTHING",
                params![key.as_str()],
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
            "SELECT id FROM generations WHERE id<>?1 AND state<>'active'",
            params![target],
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
            "SELECT id,identity,state,reason FROM generations WHERE state='active' OR id=?1 ORDER BY CASE WHEN state='active' THEN 0 ELSE 1 END,id",
            params![target],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get::<String>(1)?,
                    r.get::<String>(2)?,
                    r.get::<String>(3)?,
                ))
            },
        )?;
        data.into_iter()
            .map(|(id, identity, status, last_error)| {
                let state = match status.as_str() {
                    "building" => State::Building,
                    "validating" => State::Validating,
                    "active" => State::Active,
                    "failed" => State::Failed(last_error.clone()),
                    _ => {
                        return Err(DomainError::IndexUnavailable(
                            "invalid native semantic generation state".into(),
                        ));
                    }
                };
                let space = serde_json::from_str(&identity).map_err(|_| {
                    DomainError::IndexUnavailable("invalid stored model identity".into())
                })?;
                Ok(Generation {
                    id,
                    space,
                    state,
                    last_error,
                })
            })
            .collect()
    }

    pub fn state(&self, id: i64, state: State) -> DomainResult<()> {
        let (name, reason) = match &state {
            State::Building => ("building", ""),
            State::Validating => ("validating", ""),
            State::Active => ("active", ""),
            State::Failed(e) => ("failed", e.as_str()),
        };
        run(
            &self.conn,
            "UPDATE generations SET state=?2,reason=?3 WHERE id=?1",
            params![id, name, reason],
        )?;
        Ok(())
    }
    pub fn active_health(&self, id: i64, reason: &str) -> DomainResult<()> {
        run(
            &self.conn,
            "UPDATE generations SET reason=?2 WHERE id=?1 AND state='active' AND reason<>?2",
            params![id, reason],
        )?;
        Ok(())
    }
    pub fn activate(&self, id: i64) -> DomainResult<()> {
        transaction(&self.conn, |c| {
            // Only metadata changes while native HEAD writes are fenced. Reopening the
            // vault also prunes superseded storage if the process exits after this transaction.
            run(
                c,
                "UPDATE generations SET state='building',reason='' WHERE state='active' AND id<>?1",
                params![id],
            )?;
            if run(
                c,
                "UPDATE generations SET state='active',reason='' WHERE id=?1 AND state='validating'",
                params![id],
            )? != 1
            {
                return Err(DomainError::IndexUnavailable(
                    "candidate generation changed during validation".into(),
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
        ordinal: usize,
        vector: &[f32],
    ) -> DomainResult<()> {
        let encoded =
            serde_json::to_string(vector).map_err(|e| DomainError::Internal(e.to_string()))?;
        run(
            &self.conn,
            "INSERT INTO chunks(space,path,ordinal,embedding) VALUES(?1,?2,?3,vector32(?4))",
            params![id, path, ordinal as i64, encoded],
        )?;
        Ok(())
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
        let complete = hits.len() <= limit && self.pending(id, 1)?.is_empty();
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
    pub fn counts(&self, target: i64) -> DomainResult<BTreeMap<String, u64>> {
        let mut result = BTreeMap::new();
        for (name, n) in rows(
            &self.conn,
            "SELECT state,count(*) FROM generations WHERE state='active' OR id=?1 GROUP BY state",
            params![target],
            |r| Ok((r.get::<String>(0)?, r.get::<i64>(1)?)),
        )? {
            result.insert(format!("generation_{name}"), n as u64);
        }
        for (state, n) in rows(
            &self.conn,
            "SELECT state,(SELECT count(*) FROM items WHERE space=?1 AND ready=0) FROM generations WHERE id=?1",
            params![target],
            |row| Ok((row.get::<String>(0)?, row.get::<i64>(1)?)),
        )? {
            result.insert(format!("target_{state}"), 1);
            result.insert("target_pending".into(), n as u64);
        }
        for (name, n) in rows(
            &self.conn,
            "SELECT ready,count(*) FROM items WHERE space IN (SELECT id FROM generations WHERE state='active' OR id=?1) GROUP BY ready",
            params![target],
            |r| Ok((r.get::<i64>(0)?, r.get::<i64>(1)?)),
        )? {
            result.insert(if name == 0 { "pending" } else { "ready" }.into(), n as u64);
        }
        Ok(result)
    }
}
