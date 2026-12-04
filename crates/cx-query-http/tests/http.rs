use cx_query::prelude::*;
use cx_query_http::Http;
use serde::Deserialize;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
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
        ctx.get::<Http>().get_json(&self.0)
    }

    fn options(&self) -> Options {
        Options {
            retry: Some(cx_query::Retry::NEVER),
            stale_time: Some(StaleTime::Never),
            ..Options::INHERIT
        }
    }
}

fn serve(status: &'static str, body: &'static str) -> (String, JoinHandle<()>) {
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
        assert!(request.starts_with("get /todo http/1."));
        assert!(request.contains("\naccept: application/json\n"));
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ).unwrap();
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
    assert!(
        http.get_json::<Todo>(&url)
            .unwrap_err()
            .is::<serde_json::Error>()
    );
    server.join().unwrap();
}
