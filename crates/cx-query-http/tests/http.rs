use cx_query::prelude::*;
use cx_query_http::Http;
use serde::Deserialize;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ReadTodo(String);

#[derive(Debug, Deserialize, PartialEq, Eq)]
struct Todo {
    title: String,
}

impl Query for ReadTodo {
    type Output = Todo;

    async fn fetch(&self, ctx: &FetchCtx) -> anyhow::Result<Todo> {
        ctx.try_get::<Http>()?.get_json_async(&self.0).await
    }

    fn options(&self) -> Options {
        Options {
            retry: Some(cx_query::Retry::NEVER),
            stale_time: Some(StaleTime::Never),
            ..Options::INHERIT
        }
    }
}

fn serve(status: &'static str, body: &'static str) -> (String, JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/todo", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut request = String::new();
        let mut lines = BufReader::new(&stream).lines();
        for line in lines.by_ref() {
            let line = line.unwrap();
            if line.is_empty() {
                break;
            }
            request.push_str(&line.to_ascii_lowercase());
            request.push('\n');
        }
        assert!(request.starts_with("get /todo"));
        assert!(request.contains("\naccept: application/json\n"));
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ).unwrap();
        request
    });
    (url, server)
}

#[test]
fn loads_typed_json_through_the_query_cache() {
    let (url, server) = serve("200 OK", r#"{"title":"Buy milk"}"#);
    let client = Client::builder().provide(Http::new()).build();
    let todo = cx_query::block_on(client.fetch(ReadTodo(url.clone()))).unwrap();
    server.join().unwrap();
    assert_eq!(todo.title, "Buy milk");
    let cached = cx_query::block_on(client.fetch(ReadTodo(url))).unwrap();
    assert!(std::sync::Arc::ptr_eq(&todo, &cached));
}

#[test]
fn reports_http_status_and_invalid_json() {
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build(),
    );
    let http = Http::from_agent(agent);
    let (url, server) = serve("404 Not Found", r#"{"title":"missing"}"#);
    assert!(
        http.get_json::<Todo>(&url)
            .unwrap_err()
            .to_string()
            .contains("404")
    );
    server.join().unwrap();

    let (url, server) = serve("200 OK", r#"{"title":1}"#);
    let client = Client::builder().provide(http).build();
    let error = cx_query::block_on(client.fetch(ReadTodo(url))).unwrap_err();
    assert!(error.chain().any(|cause| cause.is::<serde_json::Error>()));
    server.join().unwrap();
}

#[test]
fn an_http_fetch_yields_the_query_worker() {
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/todo", socket.local_addr().unwrap());
    let (accepted_tx, accepted_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let (mut stream, _) = socket.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut lines = BufReader::new(&stream).lines();
        assert!(
            lines
                .next()
                .unwrap()
                .unwrap()
                .starts_with("GET /todo HTTP/1.")
        );
        for line in lines {
            if line.unwrap().is_empty() {
                break;
            }
        }
        accepted_tx.send(()).unwrap();
        release_rx.recv_timeout(Duration::from_secs(8)).unwrap();
        let body = r#"{"title":"Buy milk"}"#;
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    });

    let client = Client::builder()
        .runtime(cx_query::Threads::new(1))
        .provide(Http::new())
        .build();
    let worker = client.clone();
    let fetch = thread::spawn(move || cx_query::block_on(worker.fetch(ReadTodo(url))));
    accepted_rx.recv_timeout(Duration::from_secs(5)).unwrap();

    let (send, receive) = mpsc::channel();
    thread::spawn(move || send.send(cx_query::block_on(client.fetch(Quick))).unwrap());
    assert_eq!(
        *receive
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap(),
        42
    );

    release_tx.send(()).unwrap();
    assert_eq!(fetch.join().unwrap().unwrap().title, "Buy milk");
    server.join().unwrap();
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Quick;

impl Query for Quick {
    type Output = u32;

    async fn fetch(&self, _: &FetchCtx) -> anyhow::Result<u32> {
        Ok(42)
    }
}

#[test]
fn can_configure_headers_and_query_parameters() {
    let (url, server) = serve("200 OK", r#"{"title":"Buy milk"}"#);
    let http = Http::new();
    let todo: Todo = cx_query::block_on(http.get_json_with(&url, |request| {
        request.header("X-Test", "present").query("page", "2")
    }))
    .unwrap();
    assert_eq!(todo.title, "Buy milk");
    let request = server.join().unwrap();
    assert!(request.starts_with("get /todo?page=2 http/1."));
    assert!(request.contains("\nx-test: present\n"));
}
