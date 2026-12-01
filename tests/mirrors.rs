/*! `[mirrors]`: `embr publish` sends a version to Wally and pesde too. Each
registry here is a server on 127.0.0.1, and each index is a git folder in
the scratch folder, so the test runs offline and publishes nothing.

Unix only: the test points HOME at a scratch folder, and on Windows embr
finds the home folder without HOME. */
#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

/// what a server got: the head in lowercase, and the body.
struct Request {
    head: String,
    body: Vec<u8>,
}

type Log = Arc<Mutex<Vec<Request>>>;

/// a server that answers each request with `status` and logs it.
fn server(status: &'static str) -> (String, Log) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let shared = log.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut request = Vec::new();
            let mut buffer = [0u8; 65536];
            let (head, body) = loop {
                let read = stream.read(&mut buffer).unwrap_or(0);
                request.extend_from_slice(&buffer[..read]);
                let end = request.windows(4).position(|window| window == b"\r\n\r\n");
                if let Some(end) = end {
                    let head = String::from_utf8_lossy(&request[..end]).to_lowercase();
                    let length: usize = head
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length: "))
                        .map_or(0, |length| length.parse().unwrap());
                    if request.len() >= end + 4 + length {
                        break (head, request[end + 4..].to_vec());
                    }
                }
                if read == 0 {
                    break (String::new(), Vec::new());
                }
            };
            shared.lock().unwrap().push(Request { head, body });
            let answer = "{}";
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                answer.len()
            );
            let _ = stream.write_all(&[head.as_bytes(), answer.as_bytes()].concat());
        }
    });
    (url, log)
}

/// the request lines that a server got, such as "post /v1/publish".
fn lines(log: &Log) -> Vec<String> {
    log.lock()
        .unwrap()
        .iter()
        .map(|request| {
            let line = request.head.lines().next().unwrap_or("");
            line.trim_end_matches(" http/1.1").to_string()
        })
        .collect()
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// commits each file of `dir` as a git repository, which is what an index is.
fn commit(dir: &Path) {
    for args in [
        &["init", "-q"][..],
        &["add", "."],
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-q",
            "-m",
            "index",
        ],
    ] {
        let status = Command::new("git")
            .args(args)
            .current_dir(dir)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }
}

/// the scratch folder, the three servers and the package of one test.
struct Fixture {
    base: PathBuf,
    package: PathBuf,
    ember: (String, Log),
    wally: (String, Log),
    pesde: (String, Log),
}

/** a package `acme/my-lib` that depends on `acme/signal` and mirrors to a
Wally index and a pesde index. both indices hold `acme/signal` 2.1.0.
`mirror` is the status that the two mirrors answer a request with. */
fn fixture(name: &str, mirror: &'static str) -> Fixture {
    let base = std::env::temp_dir().join(format!("embr-test-mirrors-{name}"));
    let _ = fs::remove_dir_all(&base);
    let (ember, wally, pesde) = (server("200 OK"), server(mirror), server(mirror));

    let wally_index = base.join("wally-index");
    write(
        &wally_index.join("config.json"),
        &format!(
            r#"{{"api":"{}/","github_oauth_id":"wally-client"}}"#,
            wally.0
        ),
    );
    write(
        &wally_index.join("acme/signal"),
        "{\"package\":{\"name\":\"acme/signal\",\"version\":\"2.1.0\",\"realm\":\"shared\",\"registry\":\"x\"},\"dependencies\":{}}\n",
    );
    commit(&wally_index);

    let pesde_index = base.join("pesde-index");
    write(
        &pesde_index.join("config.toml"),
        &format!(
            "api = \"{}\"\ngithub_oauth_client_id = \"pesde-client\"\n",
            pesde.0
        ),
    );
    write(
        &pesde_index.join("acme/signal"),
        "[\"2.1.0 roblox\"]\ntarget = { environment = \"roblox\", lib = \"src/init.luau\", build_files = [\"src\"] }\n",
    );
    commit(&pesde_index);

    let package = base.join("my-lib");
    write(
        &package.join("ember.toml"),
        &format!(
            "[package]\nname = \"acme/my-lib\"\nversion = \"1.2.3\"\nlicense = \"MIT\"\n\
             description = \"a library\"\nauthors = [\"acme\"]\n\n\
             [target]\nenvironment = \"roblox\"\nmain = \"src/init.luau\"\n\n\
             [dependencies]\nSignal = {{ name = \"acme/signal\", version = \"^2.0.0\" }}\n\n\
             [mirrors]\nwally = {{ index = \"{}\" }}\npesde = {{ index = \"{}\" }}\n",
            wally_index.display(),
            pesde_index.display()
        ),
    );
    write(
        &package.join("src/init.luau"),
        "local Signal = require(\"./packages/roblox/Signal\")\nreturn Signal\n",
    );
    write(&package.join("README.md"), "# my-lib\n");
    Fixture {
        base,
        package,
        ember,
        wally,
        pesde,
    }
}

impl Fixture {
    /// runs embr in the package, with a token for each registry.
    fn run(&self, args: &[&str]) -> Output {
        self.run_in(&self.package, args)
    }

    fn run_in(&self, dir: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_embr"))
            .args(args)
            .current_dir(dir)
            .env("HOME", self.base.join("home"))
            .env("NO_COLOR", "1")
            .env("EMBER_API_URL", &self.ember.0)
            .env("EMBER_TOKEN", "ember_test")
            .env("EMBER_WALLY_TOKEN", "gho_wally")
            .env("EMBER_PESDE_TOKEN", "gho_pesde")
            .env_remove("GITHUB_ACTIONS")
            .env_remove("EMBER_INDEX_TTL_SECS")
            .stdin(std::process::Stdio::null())
            .output()
            .expect("embr runs")
    }
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn zip_files(archive: &[u8]) -> BTreeMap<String, String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(archive)).unwrap();
    (0..archive.len())
        .map(|position| {
            let mut file = archive.by_index(position).unwrap();
            let mut text = String::new();
            file.read_to_string(&mut text).unwrap();
            (file.name().unwrap().to_string(), text)
        })
        .collect()
}

fn tar_files(archive: &[u8]) -> BTreeMap<String, String> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    archive
        .entries()
        .unwrap()
        .map(|entry| {
            let mut entry = entry.unwrap();
            let mut text = String::new();
            entry.read_to_string(&mut text).unwrap();
            (entry.path().unwrap().to_string_lossy().into_owned(), text)
        })
        .collect()
}

#[test]
fn a_publish_goes_to_ember_and_then_to_each_mirror() {
    let fixture = fixture("publish", "200 OK");
    let output = fixture.run(&["publish", "--json"]);
    assert!(output.status.success(), "{}", text(&output));

    assert_eq!(lines(&fixture.ember.1), ["post /v1/publish"]);
    assert_eq!(lines(&fixture.wally.1), ["post /v1/publish"]);
    assert_eq!(lines(&fixture.pesde.1), ["post /v1/packages"]);

    // Ember gets the package as it is
    let ember = tar_files(&fixture.ember.1.lock().unwrap()[0].body);
    assert!(
        ember["src/init.luau"].contains("./packages/roblox/Signal"),
        "{ember:?}"
    );
    assert!(ember["ember.toml"].contains("[mirrors"), "{ember:?}");

    // Wally gets a zip with its own manifest, each with the token of its registry
    let wally = fixture.wally.1.lock().unwrap();
    assert!(wally[0].head.contains("authorization: bearer gho_wally"));
    let files = zip_files(&wally[0].body);
    let manifest: toml::Table = toml::from_str(&files["wally.toml"]).unwrap();
    assert_eq!(manifest["package"]["name"].as_str(), Some("acme/my-lib"));
    assert_eq!(manifest["package"]["realm"].as_str(), Some("shared"));
    assert_eq!(
        manifest["dependencies"]["Signal"].as_str(),
        Some("acme/signal@^2.0.0")
    );
    assert!(files["src/init.luau"].contains("require(\"./Signal\")"));
    assert!(files.contains_key("default.project.json"));

    // pesde gets a tarball, and a name with no `-`
    let pesde = fixture.pesde.1.lock().unwrap();
    assert!(pesde[0].head.contains("authorization: bearer gho_pesde"));
    let files = tar_files(&pesde[0].body);
    let manifest: toml::Table = toml::from_str(&files["pesde.toml"]).unwrap();
    assert_eq!(manifest["name"].as_str(), Some("acme/my_lib"));
    assert_eq!(manifest["target"]["environment"].as_str(), Some("roblox"));
    assert_eq!(
        manifest["dependencies"]["Signal"]["name"].as_str(),
        Some("acme/signal")
    );
    assert!(files["src/init.luau"].contains("require(\"../Signal\")"));

    // the JSON document says where each archive went
    let document: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let mirrors = document["published"][0]["mirrors"].as_array().unwrap();
    assert_eq!(mirrors.len(), 2);
    assert_eq!(mirrors[0]["registry"], "wally");
    assert_eq!(mirrors[0]["status"], "published");
    assert_eq!(mirrors[1]["name"], "acme/my_lib");

    // kept for a look with the real tools
    fs::write(fixture.base.join("wally.zip"), &wally[0].body).unwrap();
    fs::write(fixture.base.join("pesde.tar.gz"), &pesde[0].body).unwrap();
}

#[test]
fn a_dry_run_and_no_mirrors_send_nothing_to_a_mirror() {
    let fixture = fixture("dry-run", "200 OK");
    let output = fixture.run(&["publish", "--dry-run"]);
    assert!(output.status.success(), "{}", text(&output));
    let said = text(&output);
    assert!(
        said.contains("Would mirror acme/my-lib@1.2.3 to wally as acme/my-lib@1.2.3 (shared)"),
        "{said}"
    );
    assert!(
        said.contains("to pesde as acme/my_lib@1.2.3 (roblox)"),
        "{said}"
    );
    assert!(lines(&fixture.ember.1).is_empty());
    assert!(lines(&fixture.wally.1).is_empty());

    let output = fixture.run(&["publish", "--no-mirrors"]);
    assert!(output.status.success(), "{}", text(&output));
    assert_eq!(lines(&fixture.ember.1), ["post /v1/publish"]);
    assert!(lines(&fixture.wally.1).is_empty());
    assert!(lines(&fixture.pesde.1).is_empty());
}

#[test]
fn a_dependency_that_a_mirror_lacks_stops_the_publish_before_ember() {
    let fixture = fixture("missing", "200 OK");
    let manifest = fs::read_to_string(fixture.package.join("ember.toml")).unwrap();
    write(
        &fixture.package.join("ember.toml"),
        &manifest.replace(
            "[mirrors]",
            "Maid = { name = \"acme/maid\", version = \"^1.0.0\" }\n\n[mirrors]",
        ),
    );
    let output = fixture.run(&["publish"]);
    assert!(!output.status.success());
    let said = text(&output);
    assert!(said.contains("Cannot mirror to wally"), "{said}");
    assert!(said.contains("'Maid' must be there as acme/maid"), "{said}");
    // nothing went out, so nothing is half done
    assert!(lines(&fixture.ember.1).is_empty());
    assert!(lines(&fixture.wally.1).is_empty());
}

#[test]
fn a_mirror_that_fails_leaves_ember_done_and_mirrors_only_sends_again() {
    let fixture = fixture("failed", "500 Internal Server Error");
    let output = fixture.run(&["publish"]);
    assert!(!output.status.success());
    let said = text(&output);
    assert!(said.contains("embr publish --mirrors-only"), "{said}");
    assert!(said.contains("wally (shared), pesde (roblox)"), "{said}");
    assert_eq!(lines(&fixture.ember.1), ["post /v1/publish"]);

    let output = fixture.run(&["publish", "--mirrors-only"]);
    assert!(!output.status.success());
    // Ember got no second upload, and each mirror got its own again
    assert_eq!(lines(&fixture.ember.1).len(), 1);
    assert_eq!(lines(&fixture.wally.1).len(), 2);
    assert_eq!(lines(&fixture.pesde.1).len(), 2);
}

#[test]
fn a_version_that_a_mirror_has_is_no_failure() {
    let fixture = fixture("exists", "409 Conflict");
    let output = fixture.run(&["publish", "--mirrors-only"]);
    assert!(output.status.success(), "{}", text(&output));
    let said = text(&output);
    assert!(
        said.contains("wally has acme/my-lib@1.2.3 (shared) already"),
        "{said}"
    );
    assert!(lines(&fixture.ember.1).is_empty());
}

#[test]
fn a_private_package_goes_to_no_mirror() {
    let fixture = fixture("private", "200 OK");
    let manifest = fs::read_to_string(fixture.package.join("ember.toml")).unwrap();
    write(
        &fixture.package.join("ember.toml"),
        &manifest.replace("license =", "visibility = \"private\"\nlicense ="),
    );
    let output = fixture.run(&["publish"]);
    assert!(!output.status.success());
    assert!(text(&output).contains("not public on Ember"));
    assert!(lines(&fixture.ember.1).is_empty());
    assert!(lines(&fixture.wally.1).is_empty());
}

#[test]
fn a_yank_and_a_deprecation_reach_pesde_and_say_what_wally_lacks() {
    let fixture = fixture("yank", "200 OK");
    let output = fixture.run(&["yank", "acme/my-lib@1.2.3"]);
    assert!(output.status.success(), "{}", text(&output));
    let said = text(&output);
    assert!(said.contains("Wally has no yank"), "{said}");
    assert!(
        said.contains("Yanked acme/my_lib@1.2.3 (each target) on pesde"),
        "{said}"
    );
    assert_eq!(
        lines(&fixture.pesde.1),
        ["put /v1/packages/acme%2fmy_lib/1.2.3/all/yank"]
    );
    assert!(lines(&fixture.wally.1).is_empty());

    let output = fixture.run(&[
        "deprecate",
        "acme/my-lib",
        "It moved.",
        "--use",
        "acme/other",
    ]);
    assert!(output.status.success(), "{}", text(&output));
    let pesde = fixture.pesde.1.lock().unwrap();
    assert!(
        pesde[1]
            .head
            .starts_with("put /v1/packages/acme%2fmy_lib/deprecate")
    );
    assert_eq!(
        String::from_utf8_lossy(&pesde[1].body),
        "It moved. Use acme/other."
    );
    drop(pesde);

    // another folder holds another package, so its mirrors are not asked
    let output = fixture.run_in(&fixture.base, &["yank", "acme/my-lib@1.2.3", "--undo"]);
    assert!(output.status.success(), "{}", text(&output));
    assert_eq!(lines(&fixture.pesde.1).len(), 2);
}
