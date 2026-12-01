//! Exercise the public Rust SDK as an external consumer using a disposable server.
#[cfg(not(target_arch = "wasm32"))]
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    use brains_sdk::{
        FilePayload, FilesCapabilitiesError, FilesClient, FilesHeadFileError, INVALID_API_VERSION,
        RETIRED_API_VERSION, SessionsClient, SessionsCurrentError,
    };
    use xidl_rust_axum::reqwest::{Client, header};
    let origin = std::env::var("BRAINS_TEST_ORIGIN")?;
    let token = std::env::var("BRAINS_TEST_TOKEN")?;
    let mut headers = header::HeaderMap::new();
    headers.insert(header::AUTHORIZATION, format!("Bearer {token}").parse()?);
    let http = Client::builder().default_headers(headers).build()?;
    let base = format!("{origin}/api/v1");
    let files = FilesClient::with_http(&base, http.clone());
    let sessions = SessionsClient::with_http(&base, http);
    match std::env::args().nth(1).as_deref() {
        Some("write") => {
            assert_eq!(files.capabilities().await?.api_version, "1");
            assert!(!sessions.current().await?.actor.is_empty());
            let path = std::env::var("BRAINS_TEST_NOTE")?;
            let body = b"written with the Rust SDK".to_vec();
            let result = files
                .put_file(
                    path.clone(),
                    None,
                    Some("*".into()),
                    None,
                    None,
                    None,
                    Some("text/markdown".into()),
                    body.clone(),
                )
                .await?;
            let read = files.get_file(path, None, None).await?;
            assert!(matches!(read.r#return, FilePayload::OctetStream(content) if content == body));
            assert_eq!(read.etag, Some(format!("\"{}\"", result.r#return.revision)));
        }
        Some("invalid") => {
            assert!(
                matches!(files.capabilities().await, Err(FilesCapabilitiesError::BadRequest(e))
                if e.error.code == INVALID_API_VERSION && !e.error.request_id.is_empty())
            );
            assert!(
                matches!(sessions.current().await, Err(SessionsCurrentError::BadRequest(e))
                if e.error.code == INVALID_API_VERSION)
            );
            assert!(matches!(files.head_file("ignored.md".into()).await,
                Err(FilesHeadFileError::HeadBadRequest(e)) if e.code == INVALID_API_VERSION));
        }
        Some("retired") => {
            assert!(
                matches!(files.capabilities().await, Err(FilesCapabilitiesError::Gone(e))
                if e.error.code == RETIRED_API_VERSION && !e.error.request_id.is_empty())
            );
            assert!(
                matches!(sessions.current().await, Err(SessionsCurrentError::Gone(e))
                if e.error.code == RETIRED_API_VERSION)
            );
            assert!(matches!(files.head_file("ignored.md".into()).await,
                Err(FilesHeadFileError::HeadGone(e)) if e.code == RETIRED_API_VERSION));
        }
        _ => return Err("expected write, invalid or retired".into()),
    }
    Ok(())
}

#[cfg(target_arch = "wasm32")]
fn main() {}
