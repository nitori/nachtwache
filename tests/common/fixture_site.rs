//! A small website on a local port for the crawler to visit. Its pages can
//! be changed while a test runs, and it counts the requests it gets.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use tokio::net::TcpListener;

/// What the site answers for one path.
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    pub content_type: &'static str,
    pub body: String,
    pub headers: Vec<(&'static str, String)>,
}

impl Reply {
    pub fn status(status: u16) -> Self {
        Self {
            status,
            content_type: "text/html; charset=utf-8",
            body: format!("<title>Status {status}</title>"),
            headers: Vec::new(),
        }
    }

    pub fn header(mut self, name: &'static str, value: &str) -> Self {
        self.headers.push((name, value.to_owned()));
        self
    }

    pub fn redirect(status: u16, location: &str) -> Self {
        Self::status(status).header("location", location)
    }

    pub fn file(content_type: &'static str, body: &str) -> Self {
        Self {
            status: 200,
            content_type,
            body: body.to_owned(),
            headers: Vec::new(),
        }
    }
}

#[derive(Debug, Default)]
struct Inner {
    replies: HashMap<String, Reply>,
    /// Requested path + query, in order.
    requests: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct FixtureSite {
    /// `http://127.0.0.1:<port>`
    pub origin: String,
    inner: Arc<Mutex<Inner>>,
}

impl FixtureSite {
    /// Starts the site on a free local port. It runs until the test ends.
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let origin = format!("http://{}", listener.local_addr().expect("address"));
        let inner = Arc::new(Mutex::new(Inner::default()));

        let app = Router::new().fallback(serve).with_state(inner.clone());
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("fixture site");
        });

        Self { origin, inner }
    }

    /// An HTML page with a title and links to the given hrefs.
    pub fn page(&self, path: &str, title: &str, links: &[&str]) {
        let anchors: String = links
            .iter()
            .map(|href| format!(r#"<a href="{href}">{href}</a> "#))
            .collect();
        self.html(path, title, "", &anchors);
    }

    /// An HTML page with a title, extra tags in its head and the given body content.
    pub fn html(&self, path: &str, title: &str, head: &str, content: &str) {
        let body = format!(
            "<!doctype html><html><head><title>{title}</title>{head}</head>\
             <body><h1>{title}</h1>{content}</body></html>"
        );
        self.set(path, Reply::file("text/html; charset=utf-8", &body));
    }

    pub fn set(&self, path: &str, reply: Reply) {
        self.lock().replies.insert(path.to_owned(), reply);
    }

    /// After this the path answers 404.
    pub fn remove(&self, path: &str) {
        self.lock().replies.remove(path);
    }

    /// All requests so far, as path + query.
    pub fn requests(&self) -> Vec<String> {
        self.lock().requests.clone()
    }

    pub fn request_count(&self, path: &str) -> usize {
        self.lock().requests.iter().filter(|p| *p == path).count()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().expect("fixture site lock")
    }
}

async fn serve(State(inner): State<Arc<Mutex<Inner>>>, request: Request) -> Response {
    let path = request.uri().path_and_query().map_or_else(
        || request.uri().path().to_owned(),
        |pq| pq.as_str().to_owned(),
    );

    let reply = {
        let mut inner = inner.lock().expect("fixture site lock");
        inner.requests.push(path.clone());
        inner.replies.get(&path).cloned()
    };
    let Some(reply) = reply else {
        return (StatusCode::NOT_FOUND, "<title>Not found</title>").into_response();
    };

    let mut response = (
        StatusCode::from_u16(reply.status).expect("status"),
        [(header::CONTENT_TYPE, reply.content_type)],
        reply.body,
    )
        .into_response();
    for (name, value) in reply.headers {
        response.headers_mut().insert(
            HeaderName::from_static(name),
            HeaderValue::from_str(&value).expect("header value"),
        );
    }
    response
}
