//! `bento serve webdav`: the library as a read-only network drive (`design/cli.md` § WebDAV).

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use base64::Engine;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::catalog::{ArgOptions, Command, arg};
use crate::commands::common::map_of;
use crate::commands::space_scope::{chosen_space, space_name};
use crate::context::Context;
use crate::errors::{CliError, usage};
use crate::output::Output;
use crate::webdav::library::Library;
use crate::webdav::server::{Options, Server, serve};

pub const DEFAULT_PORT: i64 = 8765;
pub const USERNAME: &str = "bento";

/// The address of `--bind`: an IP, or `localhost`.
pub fn parse_bind(text: &str) -> Option<IpAddr> {
    let text = text.trim();
    if text.eq_ignore_ascii_case("localhost") {
        return Some(IpAddr::V4(Ipv4Addr::LOCALHOST));
    }
    text.trim_start_matches('[').trim_end_matches(']').parse().ok()
}

/// The URL people type: the bound address, or `localhost` when bound to every interface.
pub fn server_url(ip: IpAddr, port: u16) -> String {
    let host = if ip.is_unspecified() || ip.is_loopback() {
        if ip.is_ipv6() && ip.is_loopback() {
            "[::1]".to_owned()
        } else {
            "127.0.0.1".to_owned()
        }
    } else if ip.is_ipv6() {
        format!("[{ip}]")
    } else {
        ip.to_string()
    };
    format!("http://{host}:{port}/")
}

fn password() -> String {
    let bytes: [u8; 18] = rand::random();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

pub async fn webdav(ctx: &mut Context) -> Result<i32, CliError> {
    let port = ctx.flag_i64("port").unwrap_or(DEFAULT_PORT);
    let Ok(port) = u16::try_from(port) else {
        return Err(usage(&ctx.t.t("webdav.bad_port"), map_of(vec![("port", json!(port))])));
    };
    let bind_text = ctx.flag_str("bind").unwrap_or_else(|| "127.0.0.1".to_owned());
    let Some(ip) = parse_bind(&bind_text) else {
        return Err(usage(
            &ctx.t.t("webdav.bad_bind"),
            map_of(vec![("bind", json!(bind_text))]),
        ));
    };
    let remote = !ip.is_loopback();
    if remote && !ctx.flag_bool("allow_remote") {
        return Err(usage(
            &ctx.t.t("webdav.remote_needs_flag"),
            map_of(vec![("bind", json!(bind_text))]),
        ));
    }
    let space = chosen_space(ctx).await?;
    let space_id = space.as_ref().map(crate::commands::space_scope::id_of);
    let api = ctx.api().await?;
    // Fails early (engine down, setup missing, unknown space) instead of on the first file manager request.
    api.get("/drive/items", Some(json!({"limit": 1, "space": space_id})))
        .await?;
    let listener = tokio::net::TcpListener::bind(SocketAddr::new(ip, port))
        .await
        .map_err(|error| {
            CliError::new(
                "address_in_use",
                &error.to_string(),
                map_of(vec![("address", json!(SocketAddr::new(ip, port).to_string()))]),
                Some(1),
            )
        })?;
    let port = listener.local_addr().map(|address| address.port()).unwrap_or(port);
    let url = server_url(ip, port);
    let credentials = remote.then(|| (USERNAME.to_owned(), password()));
    let document = json!({
        "url": url,
        "bind": ip.to_string(),
        "port": port,
        "read_only": true,
        "space": space.as_ref().map(|space| json!({"id": crate::commands::space_scope::id_of(space)})),
        "auth": credentials.as_ref().map(|(user, password)| json!({"username": user, "password": password})),
        "trees": ["/Files", "/Photos"],
    });
    let space_label = space.as_ref().map(|space| space_name(&ctx.t, space));
    ctx.out
        .result(&document, |out, data| render(out, data, space_label.as_deref()));
    let server = Server::new(
        Library::new(api, space_id),
        Options {
            credentials: credentials.map(|(user, password)| format!("{user}:{password}")),
        },
    );
    let stop = CancellationToken::new();
    crate::daemon::spawn_signal_listener(stop.clone());
    serve(listener, server, stop)
        .await
        .map_err(|error| CliError::new("webdav_failed", &error.to_string(), serde_json::Map::new(), Some(1)))?;
    let text = ctx.t.t("webdav.stopped");
    ctx.out.note(&text);
    Ok(0)
}

fn render(out: &mut Output, data: &Value, space: Option<&str>) {
    let t = out.t;
    let url = data["url"].as_str().unwrap_or_default().to_owned();
    let port = data["port"].as_u64().unwrap_or_default().to_string();
    let host = url
        .trim_start_matches("http://")
        .rsplit_once(':')
        .map_or_else(String::new, |(host, _)| host.to_owned());
    let dav = url.replacen("http://", "dav://", 1);
    out.line(&t.t_with("webdav.serving", &[("url", url.clone())]));
    if let Some(space) = space {
        out.line(&t.t_with("webdav.space", &[("space", space.to_owned())]));
    }
    let remote = data.get("auth").is_some_and(Value::is_object);
    if let Some(auth) = data.get("auth").filter(|auth| auth.is_object()) {
        out.line(&t.t_with(
            "webdav.credentials",
            &[
                ("username", auth["username"].as_str().unwrap_or_default().to_owned()),
                ("password", auth["password"].as_str().unwrap_or_default().to_owned()),
            ],
        ));
    }
    out.line("");
    out.line(&t.t("webdav.connect"));
    let shown_host = host.clone();
    let unc_host = if host == "127.0.0.1" {
        "localhost".to_owned()
    } else {
        host
    };
    out.line(&t.t_with(
        "webdav.windows",
        &[("url", url.clone()), ("host", unc_host), ("port", port)],
    ));
    out.line(&t.t_with("webdav.macos", &[("url", url.clone())]));
    out.line(&t.t_with("webdav.linux", &[("url", dav)]));
    out.line(&t.t_with("webdav.rclone", &[("url", url)]));
    out.line("");
    out.line(&t.t("webdav.read_only"));
    if remote {
        let any = data["bind"].as_str().and_then(|bind| bind.parse::<IpAddr>().ok());
        if any.is_some_and(|ip| ip.is_unspecified()) {
            out.note(&t.t_with("webdav.any_address", &[("host", shown_host.clone())]));
        }
        out.note(&t.t("webdav.remote"));
    }
    out.note(&t.t("webdav.stop"));
}

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            path: vec!["serve"],
            summary_en: "Serve the library to other apps",
            summary_es: "Sirve la biblioteca a otras apps",
            ..Default::default()
        },
        Command {
            path: vec!["serve", "webdav"],
            summary_en: "Open the library as a read-only network drive (WebDAV)",
            summary_es: "Abre la biblioteca como unidad de red de solo lectura (WebDAV)",
            runnable: true,
            args: vec![
                arg(
                    &["--port"],
                    "Port (default 8765; 0 picks a free one)",
                    "Puerto (por defecto 8765; 0 elige uno libre)",
                    ArgOptions {
                        type_: Some("int"),
                        default: Some(json!(DEFAULT_PORT)),
                        ..Default::default()
                    },
                ),
                arg(
                    &["--bind"],
                    "Address to listen on (default 127.0.0.1)",
                    "Dirección donde escuchar (por defecto 127.0.0.1)",
                    ArgOptions {
                        default: Some(json!("127.0.0.1")),
                        metavar: Some("ADDRESS"),
                        ..Default::default()
                    },
                ),
                arg(
                    &["--allow-remote"],
                    "Allow a non-loopback address (turns on a generated password)",
                    "Permite una dirección que no sea local (activa una contraseña generada)",
                    ArgOptions {
                        action: Some("store_true"),
                        ..Default::default()
                    },
                ),
            ],
            output: "WebdavServer",
            ..Default::default()
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::test_support::FakeApi;

    #[test]
    fn bind_addresses_and_urls() {
        assert_eq!(parse_bind("localhost"), Some(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert_eq!(parse_bind("::1").map(|ip| ip.is_loopback()), Some(true));
        assert_eq!(parse_bind("[::1]").map(|ip| ip.is_loopback()), Some(true));
        assert_eq!(parse_bind("nas.bento.example"), None);
        let lan: IpAddr = "192.168.1.20".parse().unwrap();
        assert_eq!(server_url(lan, 8765), "http://192.168.1.20:8765/");
        assert_eq!(
            server_url(IpAddr::V4(Ipv4Addr::LOCALHOST), 8765),
            "http://127.0.0.1:8765/"
        );
        assert_eq!(server_url("::1".parse().unwrap(), 1), "http://[::1]:1/");
        assert_eq!(server_url("0.0.0.0".parse().unwrap(), 1), "http://127.0.0.1:1/");
        assert_ne!(password(), password());
        assert!(password().len() >= 24);
    }

    #[tokio::test]
    async fn remote_binds_need_the_flag_and_bad_values_are_refused_before_any_request() {
        let api = FakeApi::start().await;
        for argv in [
            &["serve", "webdav", "--bind", "0.0.0.0", "--json"][..],
            &["serve", "webdav", "--bind", "192.168.1.20", "--json"],
            &[
                "serve",
                "webdav",
                "--bind",
                "nas.bento.example",
                "--allow-remote",
                "--json",
            ],
            &["serve", "webdav", "--port", "70000", "--json"],
        ] {
            let result = api.cli(argv, "").await;
            assert_eq!(result.code, 2, "{argv:?}: {}", result.stderr);
            assert_eq!(result.error()["code"], "usage_error", "{argv:?}");
        }
        assert!(api.requests().is_empty());
    }

    #[tokio::test]
    async fn an_engine_that_does_not_answer_stops_it_early() {
        let api = FakeApi::start().await;
        api.on(
            "GET",
            "/drive/items",
            vec![crate::commands::test_support::error_response(
                409,
                "vault_locked",
                json!({}),
            )],
        );
        let result = api.cli(&["serve", "webdav", "--port", "0", "--json"], "").await;
        assert_ne!(result.code, 0, "{}", result.stdout);
        assert_eq!(result.error()["code"], "vault_locked");
    }
}
