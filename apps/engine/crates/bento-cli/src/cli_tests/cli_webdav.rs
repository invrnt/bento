//! `bento serve webdav` against the real API (local storage): PROPFIND and ranged GETs over a loopback socket.

use std::path::Path;

use reqwest::{Method, StatusCode};
use tokio_util::sync::CancellationToken;

use super::cli_drive_integration::LiveApi;
use crate::client::BentoClient;
use crate::webdav::library::Library;
use crate::webdav::server::{Options, Server, serve};

struct Dav {
    url: String,
    http: reqwest::Client,
    stop: CancellationToken,
}

impl Dav {
    async fn start(api: &LiveApi) -> Self {
        let client = BentoClient::new(&api.url, None, "test", 10.0).unwrap();
        let server = Server::new(Library::new(client, None), Options { credentials: None });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = CancellationToken::new();
        tokio::spawn(serve(listener, server, stop.clone()));
        Self {
            url: format!("http://127.0.0.1:{port}"),
            http: reqwest::Client::builder().no_proxy().build().unwrap(),
            stop,
        }
    }

    async fn propfind(&self, path: &str, depth: &str) -> (StatusCode, String) {
        let response = self
            .http
            .request(Method::from_bytes(b"PROPFIND").unwrap(), format!("{}{path}", self.url))
            .header("depth", depth)
            .header("content-type", "application/xml")
            .body(r#"<?xml version="1.0"?><d:propfind xmlns:d="DAV:"><d:allprop/></d:propfind>"#)
            .send()
            .await
            .unwrap();
        (response.status(), response.text().await.unwrap())
    }
}

impl Drop for Dav {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

fn write(root: &Path, path: &str, bytes: &[u8]) {
    let target = root.join(path);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(target, bytes).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn propfind_and_ranged_get_against_the_engine() {
    let api = LiveApi::start().await;
    let source = api.root.path().join("src");
    let content: Vec<u8> = (0..=255u8).cycle().take(100_000).collect();
    write(&source, "Viaje 2024/niño & mar.bin", &content);
    write(&source, "Viaje 2024/notas.md", b"# notas del viaje");
    let folder = source.join("Viaje 2024").to_string_lossy().into_owned();
    let summary = api.json(&["upload", &folder, "--to", "/"]).await;
    assert_eq!(summary["uploaded"], 2, "{summary}");

    let dav = Dav::start(&api).await;
    let (status, root) = dav.propfind("/Files/", "1").await;
    assert_eq!(status, StatusCode::MULTI_STATUS, "{root}");
    assert!(root.contains("<D:href>/Files/Viaje%202024/</D:href>"), "{root}");

    let (status, listing) = dav.propfind("/Files/Viaje%202024", "1").await;
    assert_eq!(status, StatusCode::MULTI_STATUS, "{listing}");
    let document = roxmltree::Document::parse(&listing).unwrap();
    let mut hrefs: Vec<&str> = document
        .descendants()
        .filter(|node| node.has_tag_name(("DAV:", "href")))
        .filter_map(|node| node.text())
        .collect();
    hrefs.sort_unstable();
    assert_eq!(
        hrefs,
        [
            "/Files/Viaje%202024/",
            "/Files/Viaje%202024/ni%C3%B1o%20%26%20mar.bin",
            "/Files/Viaje%202024/notas.md"
        ]
    );
    assert!(listing.contains("<D:getcontentlength>100000</D:getcontentlength>"));
    assert!(
        listing.contains("<D:getcontenttype>text/markdown</D:getcontenttype>"),
        "{listing}"
    );
    assert!(listing.contains(" GMT</D:getlastmodified>"));

    let file_url = format!("{}/Files/Viaje%202024/ni%C3%B1o%20%26%20mar.bin", dav.url);
    let ranged = dav
        .http
        .get(&file_url)
        .header("range", "bytes=1000-1999")
        .send()
        .await
        .unwrap();
    assert_eq!(ranged.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(ranged.headers()["content-range"], "bytes 1000-1999/100000");
    assert_eq!(ranged.headers()["content-length"], "1000");
    let etag = ranged.headers()["etag"].to_str().unwrap().to_owned();
    assert_eq!(ranged.bytes().await.unwrap().as_ref(), &content[1000..2000]);

    let suffix = dav
        .http
        .get(&file_url)
        .header("range", "bytes=-10")
        .send()
        .await
        .unwrap();
    assert_eq!(suffix.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(suffix.bytes().await.unwrap().as_ref(), &content[content.len() - 10..]);

    let whole = dav.http.get(&file_url).send().await.unwrap();
    assert_eq!(whole.status(), StatusCode::OK);
    assert_eq!(whole.headers()["accept-ranges"], "bytes");
    assert_eq!(whole.headers()["etag"].to_str().unwrap(), etag);
    assert_eq!(whole.bytes().await.unwrap().as_ref(), content.as_slice());

    let head = dav.http.head(&file_url).send().await.unwrap();
    assert_eq!(head.status(), StatusCode::OK);
    assert_eq!(head.headers()["content-length"], "100000");

    let outside = dav
        .http
        .get(&file_url)
        .header("range", "bytes=100000-")
        .send()
        .await
        .unwrap();
    assert_eq!(outside.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(outside.headers()["content-range"], "bytes */100000");

    let put = dav.http.put(&file_url).body("x").send().await.unwrap();
    assert_eq!(put.status(), StatusCode::FORBIDDEN);
    let (status, _) = dav.propfind("/Files/Viaje%202024/nada.txt", "0").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let after = api.json(&["ls", "/Viaje 2024"]).await;
    assert_eq!(after["items"].as_array().unwrap().len(), 2, "nothing was written");
}
