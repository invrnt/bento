//! CLI journeys against the real API (local storage)
//! served on a loopback port in this process (the `live_api` fixture), the CLI running in memory.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use bento_infrastructure::services::Services;
use bento_infrastructure::settings::Settings;

use crate::app::testing::{CliResult, invoke};
use crate::desktop::launcher::{bind_loopback, build_headless_app, serve_on};

pub(crate) struct LiveApi {
    pub(crate) url: String,
    pub(crate) root: tempfile::TempDir,
    stop: CancellationToken,
}

impl LiveApi {
    pub(crate) async fn start() -> Self {
        let root = tempfile::tempdir().unwrap();
        let data_dir = root.path().join("data");
        let settings = Settings {
            data_dir: data_dir.to_string_lossy().into_owned(),
            storage_backend: "local".to_string(),
            ..Settings::default()
        };
        std::fs::create_dir_all(&data_dir).unwrap();
        bento_infrastructure::db::migrate::run_migrations(&settings).expect("migrations");
        let services = Arc::new(Services::new(settings.clone()).expect("services"));
        let app = build_headless_app(Arc::new(settings), services, HashMap::new()).expect("app");
        let listener = bind_loopback("127.0.0.1").expect("bind");
        let port = listener.local_addr().unwrap().port();
        let stop = CancellationToken::new();
        tokio::spawn(serve_on(listener, app, stop.clone()));
        Self {
            url: format!("http://127.0.0.1:{port}"),
            root,
            stop,
        }
    }

    fn environ(&self) -> HashMap<String, String> {
        let home = self.root.path();
        [
            ("BENTO_HOME", home.join("cli-home").to_string_lossy().into_owned()),
            (
                "BENTO_DESKTOP_USER_DATA",
                home.join("no-desktop").to_string_lossy().into_owned(),
            ),
            ("BENTO_LANG", "en".to_string()),
            ("PATH", "/usr/bin:/bin".to_string()),
            ("BENTO_API_URL", self.url.clone()),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect()
    }

    async fn cli(&self, args: &[&str]) -> CliResult {
        invoke(args, self.environ(), "").await
    }

    /// `args` with `--json`; asserts exit 0 and returns the document.
    pub(crate) async fn json(&self, args: &[&str]) -> Value {
        let mut argv = args.to_vec();
        argv.push("--json");
        let result = self.cli(&argv).await;
        assert_eq!(result.code, 0, "{args:?}: {} {}", result.stdout, result.stderr);
        result.json()
    }
}

impl Drop for LiveApi {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

fn tree(root: &Path) {
    for day in ["Dia1", "Dia2"] {
        std::fs::create_dir_all(root.join("Viaje").join(day)).unwrap();
    }
    let write = |path: &str, text: &str| std::fs::write(root.join(path), text).unwrap();
    write("Viaje/Dia1/playa.txt", "arena y mar");
    write("Viaje/Dia1/copia.txt", "mismo contenido");
    write("Viaje/Dia2/misma.txt", "mismo contenido");
    write("Viaje/Dia2/notas.md", "# notas del viaje");
    write("Viaje/.DS_Store", "junk");
    write("Viaje/.oculto", "hidden");
}

fn text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

fn names(listing: &Value) -> Vec<String> {
    listing["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["name"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mkdir_p_is_idempotent_and_reuses_folders() {
    let api = LiveApi::start().await;
    let first = api.json(&["mkdir", "-p", "/Documentos/Facturas/2024"]).await;
    let second = api.json(&["mkdir", "-p", "Documentos/Facturas/2024/"]).await;
    assert_eq!(first["items"][0]["path"], "/Documentos/Facturas/2024");
    assert_eq!(first["items"][0]["created"], true);
    assert_eq!(second["items"][0]["created"], false);
    assert_eq!(second["items"][0]["id"], first["items"][0]["id"]);

    let exists = api.cli(&["mkdir", "/Documentos", "--json"]).await;
    assert_eq!(exists.code, 4, "{}", exists.stderr);
    assert_eq!(exists.error()["code"], "path_exists");
    let missing_parent = api.cli(&["mkdir", "/Nada/Mas", "--json"]).await;
    assert_eq!(missing_parent.code, 3, "{}", missing_parent.stderr);
    assert_eq!(missing_parent.error()["code"], "path_not_found");
    let plain = api.json(&["mkdir", "/Documentos/Contratos"]).await;
    assert_eq!(plain["items"][0]["path"], "/Documentos/Contratos");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upload_tree_then_rerun_uploads_nothing() {
    let api = LiveApi::start().await;
    let source = api.root.path().join("src");
    tree(&source);
    let viaje = source.join("Viaje").to_string_lossy().into_owned();

    let summary = api.json(&["upload", &viaje, "--to", "/Fotos"]).await;
    assert_eq!(summary["uploaded"], 3, "{summary}");
    assert_eq!(summary["duplicates"], 1, "identical content inside the batch");
    assert_eq!(summary["failed"], 0);
    let by_name: HashMap<String, Value> = summary["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            let name = Path::new(item["local_path"].as_str().unwrap()).file_name().unwrap();
            (name.to_string_lossy().into_owned(), item.clone())
        })
        .collect();
    assert_eq!(by_name["playa.txt"]["path"], "/Fotos/Viaje/Dia1/playa.txt");
    assert_eq!(by_name[".DS_Store"]["reason"], "junk");
    assert_eq!(by_name[".oculto"]["reason"], "hidden");

    let listing = api.json(&["ls", "/Fotos/Viaje"]).await;
    assert_eq!(names(&listing), ["Dia1", "Dia2"]);
    assert_eq!(listing["items"][0]["path"], "/Fotos/Viaje/Dia1");

    let again = api.json(&["upload", &viaje, "--to", "/Fotos"]).await;
    assert_eq!(again["uploaded"], 0);
    assert_eq!(again["duplicates"], 4);
    let duplicates: Vec<&str> = again["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["status"] == "duplicate")
        .filter_map(|item| item["path"].as_str())
        .collect();
    assert!(duplicates.contains(&"/Fotos/Viaje/Dia1/playa.txt"), "{duplicates:?}");
}

/// The `tree` half of "upload a tree, then a rerun uploads nothing".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tree_shows_the_uploaded_folders() {
    let api = LiveApi::start().await;
    let source = api.root.path().join("src");
    tree(&source);
    let viaje = source.join("Viaje").to_string_lossy().into_owned();
    api.json(&["upload", &viaje, "--to", "/Fotos"]).await;
    let listing = api.json(&["tree", "/Fotos", "--depth", "5"]).await;
    assert_eq!(listing["root"]["children"][0]["name"], "Viaje");
    let human = api.cli(&["tree", "/Fotos"]).await;
    assert!(human.stdout.contains("└── Viaje/"), "{}", human.stdout);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contents_only_flatten_and_dry_run() {
    let api = LiveApi::start().await;
    let source = api.root.path().join("src");
    tree(&source);
    let contents = format!("{}/", source.join("Viaje").to_string_lossy());
    let dry = api
        .json(&["upload", &contents, "--to", "/Plano", "--flatten", "--dry-run"])
        .await;
    assert_eq!(dry["dry_run"], true);
    assert_eq!(dry["planned"], 3);
    assert_eq!(dry["uploaded"], 0);
    assert_eq!(
        api.cli(&["ls", "/Plano", "--json"]).await.code,
        3,
        "the dry run created nothing"
    );

    let flat = api
        .json(&["upload", &contents, "--to", "/Plano", "--flatten", "--include", "*.txt"])
        .await;
    assert_eq!(flat["uploaded"], 2);
    let mut listed = names(&api.json(&["ls", "/Plano"]).await);
    listed.sort();
    assert_eq!(listed, ["copia.txt", "playa.txt"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn organize_move_rename_remove_and_restore() {
    let api = LiveApi::start().await;
    let note = api.root.path().join("factura.txt");
    std::fs::write(&note, "factura de la luz").unwrap();
    api.json(&["upload", &note.to_string_lossy(), "--to", "/Entrada"]).await;
    api.json(&["mkdir", "-p", "/Documentos/Facturas"]).await;

    let moved = api.json(&["mv", "/Entrada/factura.txt", "/Documentos/Facturas"]).await;
    assert_eq!(moved["items"][0]["path"], "/Documentos/Facturas/factura.txt");
    let renamed = api
        .json(&[
            "mv",
            "/Documentos/Facturas/factura.txt",
            "/Documentos/Facturas/luz-2024.txt",
        ])
        .await;
    assert_eq!(renamed["items"][0]["path"], "/Documentos/Facturas/luz-2024.txt");
    let again = api
        .json(&["rename", "/Documentos/Facturas/luz-2024.txt", "luz-enero-2024.txt"])
        .await;
    assert_eq!(again["path"], "/Documentos/Facturas/luz-enero-2024.txt");

    let file = "/Documentos/Facturas/luz-enero-2024.txt";
    let stat = api.json(&["stat", file, "/Documentos"]).await;
    let kinds: Vec<&str> = stat["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["asset", "folder"]);
    let asset_id = stat["items"][0]["asset"]["id"].as_str().unwrap().to_string();
    assert_eq!(
        api.json(&["stat", &format!("id:{asset_id}")]).await["items"][0]["path"],
        file
    );

    assert_eq!(
        api.cli(&["rm", "/Documentos/Facturas", "--json"]).await.code,
        2,
        "folders need -r"
    );
    let removed = api.json(&["rm", file]).await;
    assert_eq!(removed["items"][0]["status"], "trashed");
    assert_eq!(api.cli(&["stat", file, "--json"]).await.code, 3);
    assert_eq!(names(&api.json(&["trash"]).await), ["luz-enero-2024.txt"]);
    let restored = api.json(&["trash", "restore", "luz-enero-2024.txt"]).await;
    assert_eq!(restored["restored"], 1);
    assert_eq!(api.json(&["stat", file]).await["items"][0]["kind"], "asset");

    let partial = api.cli(&["rm", file, "/No/Existe", "--json"]).await;
    assert_eq!(partial.code, 7, "{}", partial.stderr);
    let statuses: Vec<Value> = partial.json()["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["status"].clone())
        .collect();
    assert_eq!(statuses, [serde_json::json!("trashed"), serde_json::json!("failed")]);

    let purge = api.cli(&["trash", "purge", "luz-enero-2024.txt", "--json"]).await;
    assert_eq!(purge.code, 2, "{}", purge.stderr);
    assert_eq!(purge.error()["code"], "confirmation_required");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ambiguous_names_need_ids() {
    let api = LiveApi::start().await;
    for _ in 0..2 {
        api.cli(&[
            "api",
            "POST",
            "/drive/folders",
            "--data",
            r#"{"name": "Gemelas"}"#,
            "--json",
        ])
        .await;
    }
    let result = api.cli(&["ls", "/Gemelas", "--json"]).await;
    assert_eq!(result.code, 4, "{}", result.stderr);
    assert_eq!(result.error()["code"], "path_ambiguous");
    let candidates = result.error()["details"]["candidates"].as_array().unwrap().clone();
    assert_eq!(candidates.len(), 2);
    let first = format!("id:{}", candidates[0]["id"].as_str().unwrap());
    assert_eq!(api.json(&["ls", &first]).await["items"], serde_json::json!([]));
    // mkdir -p reuses the oldest of the twins instead of failing or creating a third.
    let ensured = api.json(&["mkdir", "-p", "/Gemelas/Dentro"]).await;
    assert_eq!(ensured["items"][0]["path"], "/Gemelas/Dentro");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn find_download_round_trip_and_cat() {
    let api = LiveApi::start().await;
    let source = api.root.path().join("src");
    tree(&source);
    api.json(&["upload", &source.join("Viaje").to_string_lossy(), "--to", "/Fotos"])
        .await;

    let found = api.json(&["find", "playa"]).await;
    assert!(
        found["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["path"] == "/Fotos/Viaje/Dia1/playa.txt"),
        "{found}"
    );

    let target = api.root.path().join("out");
    let to = target.to_string_lossy().into_owned();
    let downloaded = api.json(&["download", "-r", "/Fotos/Viaje", "--to", &to]).await;
    assert_eq!(downloaded["failed"], 0);
    assert_eq!(downloaded["downloaded"], 3);
    assert_eq!(text(&target.join("Viaje/Dia1/playa.txt")), "arena y mar");
    assert_eq!(text(&target.join("Viaje/Dia2/notas.md")), "# notas del viaje");

    let second = api.json(&["download", "-r", "/Fotos/Viaje", "--to", &to]).await;
    assert_eq!(second["downloaded"], 0);
    assert_eq!(second["skipped"], 3);

    let one = api.root.path().join("one").to_string_lossy().into_owned();
    let single = api
        .json(&["download", "/Fotos/Viaje/Dia1/playa.txt", "--to", &one, "--overwrite"])
        .await;
    assert_eq!(single["downloaded"], 1);
    assert_eq!(
        api.cli(&["download", "/Fotos/Viaje", "--json"]).await.code,
        2,
        "folders need -r"
    );

    let cat = api.cli(&["cat", "/Fotos/Viaje/Dia2/notas.md"]).await;
    assert_eq!(cat.code, 0, "{}", cat.stderr);
    assert_eq!(cat.stdout, "# notas del viaje");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_and_human_ls_in_spanish() {
    let api = LiveApi::start().await;
    let status = api.cli(&["status", "--json"]).await;
    assert_eq!(status.code, 0, "{}", status.stderr);
    assert_eq!(
        status.json()["setup"],
        serde_json::json!({"required": false, "reason": null, "next": null})
    );
    assert_eq!(status.json()["target"]["kind"], "url");
    api.json(&["mkdir", "-p", "/Documentos"]).await;
    let human = api.cli(&["ls", "/", "-l", "--lang", "es"]).await;
    assert!(human.stdout.contains("carpeta"), "{}", human.stdout);
    assert!(human.stdout.contains("Documentos/"), "{}", human.stdout);
    let empty = api.cli(&["ls", "/Documentos", "--lang", "es"]).await;
    assert!(empty.stdout.contains("está vacía"), "{}", empty.stdout);
}
