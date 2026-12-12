#![cfg_attr(all(target_arch = "wasm32", target_os = "unknown"), no_main)]
#![cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]

use bytes::Bytes;
use cx_query::prelude::*;
use serde::Deserialize;
use std::time::Duration;
use tokio::runtime::{Builder, Handle};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Todo(String);

#[derive(Deserialize)]
struct TodoData {
    title: String,
}

impl Query for Todo {
    type Output = TodoData;

    async fn fetch(&self, cx: &FetchContext) -> anyhow::Result<TodoData> {
        let response = cx.try_get::<reqwest::Client>()?.get(&self.0).send().await?;
        Ok(response.error_for_status()?.json().await?)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Image(String);

impl Query for Image {
    type Output = Bytes;

    async fn fetch(&self, cx: &FetchContext) -> anyhow::Result<Bytes> {
        let response = cx.try_get::<reqwest::Client>()?.get(&self.0).send().await?;
        Ok(response.error_for_status()?.bytes().await?)
    }
}

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let (Some(todo), Some(image), None) = (args.next(), args.next(), args.next()) else {
        anyhow::bail!("usage: http <json-api-url> <image-url>");
    };

    Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let http = reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .build()?;
            let client = Client::builder()
                .runtime(Handle::current())
                .provide(http)
                .build();
            let todo = client.fetch(Todo(todo)).await?;
            let image = client.fetch(Image(image)).await?;
            println!("{}", todo.title);
            println!("Image downloaded ({} bytes)", image.len());
            Ok(())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    const PIXEL: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff\x21\xf9\x04\x01\x00\x00\x00\x00\x2c\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x01\x44\x00\x3b";

    #[test]
    fn fetches_json_and_image_with_a_shared_client() -> anyhow::Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let server = std::thread::spawn(move || -> std::io::Result<()> {
            for (path, content_type, body) in [
                (
                    "/todo",
                    "application/json",
                    br#"{"title":"Buy milk"}"#.as_slice(),
                ),
                ("/image", "image/gif", PIXEL),
            ] {
                let (mut stream, _) = listener.accept()?;
                stream.set_read_timeout(Some(Duration::from_secs(5)))?;
                let mut request = BufReader::new(&mut stream);
                let mut line = String::new();
                request.read_line(&mut line)?;
                assert_eq!(line.split_whitespace().nth(1), Some(path));
                loop {
                    line.clear();
                    if request.read_line(&mut line)? == 0 || line == "\r\n" {
                        break;
                    }
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )?;
                stream.write_all(body)?;
            }
            Ok(())
        });
        Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async {
                let http = reqwest::Client::builder()
                    .timeout(Duration::from_secs(5))
                    .no_proxy()
                    .build()?;
                let client = Client::builder()
                    .runtime(Handle::current())
                    .provide(http)
                    .build();
                let todo = client.fetch(Todo(format!("http://{addr}/todo"))).await?;
                let image = client.fetch(Image(format!("http://{addr}/image"))).await?;
                assert_eq!(todo.title, "Buy milk");
                assert_eq!(&image[..], PIXEL);
                anyhow::Ok(())
            })?;
        server.join().expect("the HTTP fixture completed")?;
        Ok(())
    }
}
