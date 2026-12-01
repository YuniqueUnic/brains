//! Resolve the HTTP contract before authentication, accounting or a generated handler runs.
use axum::{
    http::{HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode, header::VARY},
    response::Response,
};
use futures::future::{Either, Ready, ready};
use std::{
    future::Future,
    marker::PhantomData,
    pin::Pin,
    task::{Context, Poll},
};
use tower::{Layer, Service};

/// Implemented by the catalog generator for the released xidl version enum.
pub trait Catalog: Copy + Send + Sync + Unpin + 'static {
    const HEADER: &'static str;
    const INVALID_CODE: &'static str;
    const RETIRED_CODE: &'static str;
    const BASELINE: Self;
    fn lookup(value: &[u8]) -> Result<Self, Rejection>;
    fn date(self) -> &'static str;
}

pub enum Rejection {
    Invalid,
    Retired,
}

pub fn is_api_path(path: &str) -> bool {
    path == "/api" || path.starts_with("/api/")
}

/// Mount one generated router for the typed date already selected at ingress.
pub fn dispatch<V: Catalog>(
    select: impl Fn(V) -> Option<axum::Router> + Clone + Send + Sync + 'static,
) -> axum::routing::MethodRouter {
    axum::routing::any(
        move |axum::Extension(version): axum::Extension<V>, request: axum::extract::Request| {
            let selected = select(version);
            async move {
                match selected {
                    Some(mut router) => router.call(request).await,
                    None => Ok(Rejection::Retired.response::<V>(request.method())),
                }
            }
        },
    )
}

fn vary(headers: &mut HeaderMap, name: &'static str) {
    let present = headers.get_all(VARY).iter().any(|field| {
        field.to_str().is_ok_and(|value| {
            value
                .split(',')
                .map(str::trim)
                .any(|v| v == "*" || v.eq_ignore_ascii_case(name))
        })
    });
    if !present {
        headers.append(VARY, HeaderValue::from_static(name));
    }
}

impl Rejection {
    fn response<V: Catalog>(self, method: &Method) -> Response {
        let (status, code, message) = match self {
            Self::Invalid => (
                StatusCode::BAD_REQUEST,
                V::INVALID_CODE,
                "Expected one supported API date.",
            ),
            Self::Retired => (
                StatusCode::GONE,
                V::RETIRED_CODE,
                "The requested API date has been retired.",
            ),
        };
        let id = brains_domain::HexId::generate();
        let mut response =
            crate::error::for_method(method, status, code, message.into(), id.as_str());
        vary(response.headers_mut(), V::HEADER);
        response
    }
}

#[derive(Clone, Copy, Default)]
pub struct VersionLayer<V>(PhantomData<V>);

impl<V> VersionLayer<V> {
    pub const fn new() -> Self {
        Self(PhantomData)
    }
}

impl<S, V> Layer<S> for VersionLayer<V> {
    type Service = Versioned<S, V>;
    fn layer(&self, service: S) -> Self::Service {
        Versioned {
            service,
            version: PhantomData,
        }
    }
}

#[derive(Clone)]
pub struct Versioned<S, V> {
    service: S,
    version: PhantomData<V>,
}

// Keep the inner service's Send behavior on both native and single-threaded Workers.
pub struct VersionResponse<F, V> {
    inner: Pin<Box<F>>,
    selected: Option<V>,
}

impl<E, F: Future<Output = Result<Response, E>>, V: Catalog> Future for VersionResponse<F, V> {
    type Output = Result<Response, E>;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let selected = self.selected;
        self.inner.as_mut().poll(cx).map(|result| {
            result.map(|mut response| {
                if let Some(version) = selected {
                    let headers = response.headers_mut();
                    let name = HeaderName::from_bytes(V::HEADER.as_bytes())
                        .expect("validated catalog header");
                    headers.insert(name, HeaderValue::from_static(version.date()));
                    vary(headers, V::HEADER);
                }
                response
            })
        })
    }
}

impl<S, B, V> Service<Request<B>> for Versioned<S, V>
where
    S: Service<Request<B>, Response = Response>,
    V: Catalog,
{
    type Response = Response;
    type Error = S::Error;
    type Future = Either<Ready<Result<Response, S::Error>>, VersionResponse<S::Future, V>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.service.poll_ready(cx)
    }

    fn call(&mut self, mut request: Request<B>) -> Self::Future {
        let path = request.uri().path();
        let selected = if is_api_path(path) {
            let mut fields = request.headers().get_all(V::HEADER).iter();
            let version = match (fields.next(), fields.next()) {
                (None, _) => Ok(V::BASELINE),
                (Some(value), None) => V::lookup(value.as_bytes()),
                _ => Err(Rejection::Invalid),
            };
            match version {
                Ok(version) => {
                    request.extensions_mut().insert(version);
                    Some(version)
                }
                Err(error) => {
                    return Either::Left(ready(Ok(error.response::<V>(request.method()))));
                }
            }
        } else {
            None
        };
        Either::Right(VersionResponse {
            inner: Box::pin(self.service.call(request)),
            selected,
        })
    }
}
