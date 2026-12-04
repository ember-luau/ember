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

/// what Ember answers when it has no version of a package.
const NOTHING: &str = "{}";

/// what Ember answers when it has `acme/my-lib` 1.2.3 for the roblox target.
const HELD: &str = r#"{"versions":{"1.2.3 roblox":{}}}"#;

/// a server that answers each request with `status` and the body `answer`, and logs it.
fn server(status: &'static str, answer: &'static str) -> (String, Log) {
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
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                answer.len()
            );
            let _ = stream.write_all(&[head.as_bytes(), answer.as_bytes()].concat());
        }
    });
    (url, log)
}

/// the uploads among the requests that a server got.
fn posts(log: &Log) -> usize {
    let lines = lines(log);
    lines
        .iter()
        .filter(|line| line.starts_with("post "))
        .count()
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
`mirror` is the status that the two mirrors answer a request with. Ember
has no version of the package. */
fn fixture(name: &str, mirror: &'static str) -> Fixture {
    fixture_on(name, mirror, NOTHING)
}

/// [`fixture`] with an Ember that answers each request with `ember`, such as [`HELD`].
fn fixture_on(name: &str, mirror: &'static str, ember: &'static str) -> Fixture {
    let base = std::env::temp_dir().join(format!("embr-test-mirrors-{name}"));
    let _ = fs::remove_dir_all(&base);
    let (ember, wally, pesde) = (
        server("200 OK", ember),
        server(mirror, "{}"),
        server(mirror, "{}"),
    );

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
    /// writes the `ember.toml` of the package. `{wally}` and `{pesde}` stand for the two indices.
    fn manifest(&self, text: &str) {
        let index = |name: &str| self.base.join(name).display().to_string();
        let text = text
            .replace("{wally}", &index("wally-index"))
            .replace("{pesde}", &index("pesde-index"));
        write(&self.package.join("ember.toml"), &text);
    }

    /// puts an `alloy` on PATH whose build fails.
    fn failing_alloy(&self) {
        use std::os::unix::fs::PermissionsExt;
        let alloy = self.base.join("bin/alloy");
        write(&alloy, "#!/bin/sh\nexit 1\n");
        fs::set_permissions(&alloy, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// runs embr in the package, with a token for each registry.
    fn run(&self, args: &[&str]) -> Output {
        self.run_in(&self.package, args)
    }

    fn run_in(&self, dir: &Path, args: &[&str]) -> Output {
        // `bin` comes first, so a test can put its own `alloy` there
        let path = std::env::join_paths(
            std::iter::once(self.base.join("bin"))
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap();
        Command::new(env!("CARGO_BIN_EXE_embr"))
            .args(args)
            .current_dir(dir)
            .env("PATH", path)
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
    let fixture = fixture_on("failed", "500 Internal Server Error", HELD);
    let output = fixture.run(&["publish"]);
    assert!(!output.status.success());
    let said = text(&output);
    assert!(said.contains("embr publish --mirrors-only"), "{said}");
    assert!(said.contains("wally (shared), pesde (roblox)"), "{said}");
    assert_eq!(lines(&fixture.ember.1), ["post /v1/publish"]);

    let output = fixture.run(&["publish", "--mirrors-only"]);
    assert!(!output.status.success());
    // Ember got no second upload, and each mirror got its own again
    assert_eq!(posts(&fixture.ember.1), 1);
    assert_eq!(lines(&fixture.wally.1).len(), 2);
    assert_eq!(lines(&fixture.pesde.1).len(), 2);
}

#[test]
fn a_version_that_a_mirror_has_is_no_failure() {
    let fixture = fixture_on("exists", "409 Conflict", HELD);
    let output = fixture.run(&["publish", "--mirrors-only"]);
    assert!(output.status.success(), "{}", text(&output));
    let said = text(&output);
    assert!(
        said.contains("wally has acme/my-lib@1.2.3 (shared) already"),
        "{said}"
    );
    // embr asks Ember what it has, and uploads nothing there
    assert_eq!(lines(&fixture.ember.1), ["get /v1/packages/acme/my-lib"]);
}

#[test]
fn mirrors_only_sends_nothing_of_a_version_that_ember_lacks() {
    let fixture = fixture("lacks", "200 OK");
    let output = fixture.run(&["publish", "--mirrors-only"]);
    assert!(!output.status.success());
    let said = text(&output);
    assert!(
        said.contains("Ember has no acme/my-lib@1.2.3 (roblox)"),
        "{said}"
    );
    assert_eq!(posts(&fixture.ember.1), 0);
    assert!(lines(&fixture.wally.1).is_empty());
    assert!(lines(&fixture.pesde.1).is_empty());
}

#[test]
fn mirrors_only_sends_nothing_of_a_version_that_ember_has_yanked() {
    let fixture = fixture_on(
        "yanked",
        "200 OK",
        r#"{"versions":{"1.2.3 roblox":{"yanked":true}}}"#,
    );
    let output = fixture.run(&["publish", "--mirrors-only"]);
    assert!(!output.status.success());
    let said = text(&output);
    assert!(
        said.contains("acme/my-lib@1.2.3 (roblox) is yanked on Ember"),
        "{said}"
    );
    assert!(lines(&fixture.wally.1).is_empty());
    assert!(lines(&fixture.pesde.1).is_empty());
}

#[test]
fn mirrors_only_needs_a_mirror_that_is_on() {
    let fixture = fixture_on("off", "200 OK", HELD);
    let manifest = fs::read_to_string(fixture.package.join("ember.toml")).unwrap();
    let (rest, _) = manifest.split_once("[mirrors]").unwrap();
    write(
        &fixture.package.join("ember.toml"),
        &format!("{rest}[mirrors]\nwally = false\npesde = false\n"),
    );
    let output = fixture.run(&["publish", "--mirrors-only"]);
    assert!(!output.status.success());
    let said = text(&output);
    assert!(said.contains("each entry under [mirrors]"), "{said}");
    assert!(!said.contains("has no [mirrors] table"), "{said}");

    write(&fixture.package.join("ember.toml"), rest);
    let output = fixture.run(&["publish", "--mirrors-only"]);
    assert!(!output.status.success());
    assert!(text(&output).contains("has no [mirrors] table"));
    assert!(lines(&fixture.wally.1).is_empty());
}

/// what Ember answers when the channel `beta` of 1.2.3 has two versions.
const BETA: &str =
    r#"{"versions":{"1.2.3 roblox":{},"1.2.3-beta.1 roblox":{},"1.2.3-beta.2 roblox":{}}}"#;

#[test]
fn mirrors_only_with_a_channel_sends_the_newest_version_of_the_channel() {
    let fixture = fixture_on("channel", "200 OK", BETA);
    let output = fixture.run(&["publish", "--mirrors-only", "--channel", "beta"]);
    assert!(output.status.success(), "{}", text(&output));
    assert_eq!(posts(&fixture.ember.1), 0);
    let files = zip_files(&fixture.wally.1.lock().unwrap()[0].body);
    let manifest: toml::Table = toml::from_str(&files["wally.toml"]).unwrap();
    assert_eq!(
        manifest["package"]["version"].as_str(),
        Some("1.2.3-beta.2")
    );
    let files = tar_files(&fixture.pesde.1.lock().unwrap()[0].body);
    let manifest: toml::Table = toml::from_str(&files["pesde.toml"]).unwrap();
    assert_eq!(manifest["version"].as_str(), Some("1.2.3-beta.2"));

    // Ember has no version of this channel, so nothing more goes out
    let output = fixture.run(&["publish", "--mirrors-only", "--channel", "rc"]);
    assert!(!output.status.success());
    let said = text(&output);
    assert!(said.contains("on the channel rc"), "{said}");
    assert_eq!(lines(&fixture.wally.1).len(), 1);
}

#[test]
fn a_channel_publish_names_the_channel_in_the_command_that_sends_again() {
    let fixture = fixture_on("channel-failed", "500 Internal Server Error", BETA);
    let output = fixture.run(&["publish", "--channel", "beta", "--target", "roblox"]);
    assert!(!output.status.success());
    let said = text(&output);
    assert!(
        said.contains("run `embr publish --mirrors-only --channel beta --target roblox`"),
        "{said}"
    );
    // the publish made the next version of the channel
    let ember = fixture.ember.1.lock().unwrap();
    let upload = ember
        .iter()
        .find(|request| request.head.starts_with("post "))
        .unwrap();
    assert!(
        tar_files(&upload.body)["ember.toml"].contains("1.2.3-beta.3"),
        "{said}"
    );
}

/// a manifest with a roblox target and a second target, and Wally as the one mirror.
const TWO_TARGETS: &str = "[package]\nname = \"acme/my-lib\"\nversion = \"1.2.3\"\nlicense = \"MIT\"\n\
     authors = [\"acme\"]\n\n\
     [[target]]\nenvironment = \"roblox\"\nmain = \"src/init.luau\"\n\n\
     [[target]]\nSECOND\nmain = \"src/init.luau\"\n\n\
     [mirrors]\nwally = { index = \"{wally}\" }\n";

#[test]
fn a_target_that_owns_no_slot_sends_nothing_to_wally() {
    let fixture = fixture("slots", "200 OK");
    fixture.manifest(&TWO_TARGETS.replace("SECOND", "environment = \"lune\""));
    write(&fixture.package.join("src/init.luau"), "return {}\n");
    let output = fixture.run(&["publish", "--target", "lune"]);
    assert!(output.status.success(), "{}", text(&output));
    let said = text(&output);
    assert!(
        said.contains("Skipping wally (shared): the target roblox owns it"),
        "{said}"
    );
    assert_eq!(posts(&fixture.ember.1), 1);
    assert!(lines(&fixture.wally.1).is_empty());

    // the roblox target takes its own slot in its own run
    let output = fixture.run(&["publish", "--target", "roblox"]);
    assert!(output.status.success(), "{}", text(&output));
    assert_eq!(lines(&fixture.wally.1), ["post /v1/publish"]);
}

#[test]
fn a_failed_target_keeps_the_command_that_sends_the_mirrors_again() {
    let fixture = fixture_on("build-failed", "500 Internal Server Error", HELD);
    fixture
        .manifest(&TWO_TARGETS.replace("SECOND", "environment = \"roblox\"\nlanguage = \"alloy\""));
    write(&fixture.package.join("src/init.luau"), "return {}\n");
    fixture.failing_alloy();

    // Ember takes the roblox target, Wally fails, and the alloy build fails
    let output = fixture.run(&["publish"]);
    assert!(!output.status.success());
    let said = text(&output);
    assert_eq!(posts(&fixture.ember.1), 1);
    assert!(
        said.contains("Publishing failed for 1 target: roblox-alloy"),
        "{said}"
    );
    assert!(said.contains("run `embr publish --mirrors-only`"), "{said}");

    // a build that fails is the failure of its target in a --mirrors-only run too
    let output = fixture.run(&["publish", "--mirrors-only", "--target", "roblox-alloy"]);
    assert!(!output.status.success());
    let said = text(&output);
    assert!(said.contains("`alloy build` runs before publish"), "{said}");
    assert_eq!(lines(&fixture.wally.1).len(), 1);
}

#[test]
fn a_require_that_embr_cannot_move_stops_the_publish_before_ember() {
    let fixture = fixture("instance", "200 OK");
    write(
        &fixture.package.join("src/init.luau"),
        "local Signal = require(script.Parent.packages.roblox.Signal)\nreturn Signal\n",
    );
    let output = fixture.run(&["publish"]);
    assert!(!output.status.success());
    let said = text(&output);
    assert!(
        said.contains("embr could not move the require at src/init.luau:1"),
        "{said}"
    );
    assert!(said.contains("--no-mirrors"), "{said}");
    assert!(lines(&fixture.ember.1).is_empty());
    assert!(lines(&fixture.wally.1).is_empty());
    assert!(lines(&fixture.pesde.1).is_empty());

    let output = fixture.run(&["publish", "--no-mirrors"]);
    assert!(output.status.success(), "{}", text(&output));
}

/** a workspace with three members: `core` and `app`, which depends on
`core`, go to Wally, and `plain` goes to Ember alone. `core` is the
`[mirrors]` table of `core`. */
fn workspace(fixture: &Fixture, core: &str) -> PathBuf {
    let root = fixture.base.join("workspace");
    let _ = fs::remove_dir_all(&root);
    let index = fixture.base.join("wally-index").display().to_string();
    write(
        &root.join("ember.toml"),
        "[package]\nname = \"acme/root\"\nversion = \"0.0.0\"\nprivate = true\n\n\
         [target]\nenvironment = \"roblox\"\nworkspace = [\"packages/*\"]\n",
    );
    let member = |name: &str, rest: &str, source: &str| {
        write(
            &root.join(format!("packages/{name}/ember.toml")),
            &format!(
                "[package]\nname = \"acme/{name}\"\nversion = \"1.2.3\"\nlicense = \"MIT\"\n\n\
                 [target]\nenvironment = \"roblox\"\nmain = \"src/init.luau\"\n\n{}",
                rest.replace("{wally}", &index)
            ),
        );
        write(&root.join(format!("packages/{name}/src/init.luau")), source);
    };
    member("core", core, "return {}\n");
    member(
        "app",
        "[dependencies]\nCore = { workspace = \"acme/core\", version = \"^\" }\n\n\
         [mirrors]\nwally = { index = \"{wally}\" }\n",
        "return require(\"./packages/roblox/Core\")\n",
    );
    member("plain", "", "return {}\n");
    root
}

#[test]
fn a_workspace_mirrors_the_members_that_have_a_mirror_on() {
    let fixture = fixture_on("workspace", "200 OK", HELD);
    let root = workspace(
        &fixture,
        "[mirrors]\nwally = { name = \"acme-studio/core\", index = \"{wally}\" }\n",
    );
    let output = fixture.run_in(&root, &["publish", "--mirrors-only"]);
    assert!(output.status.success(), "{}", text(&output));
    let said = text(&output);
    assert!(
        said.contains("Skipping acme/plain: no mirror is on"),
        "{said}"
    );
    assert_eq!(posts(&fixture.ember.1), 0);

    // `app` names `core` as Wally has it: under the name that `core` sets
    let wally = fixture.wally.1.lock().unwrap();
    let manifests: Vec<toml::Table> = wally
        .iter()
        .map(|request| toml::from_str(&zip_files(&request.body)["wally.toml"]).unwrap())
        .collect();
    assert_eq!(manifests.len(), 2);
    let app = manifests
        .iter()
        .find(|manifest| manifest["package"]["name"].as_str() == Some("acme/app"))
        .unwrap();
    assert_eq!(
        app["dependencies"]["Core"].as_str(),
        Some("acme-studio/core@^1.2.3")
    );
}

#[test]
fn a_member_that_goes_to_no_mirror_stops_the_package_that_depends_on_it() {
    let fixture = fixture("workspace-member", "200 OK");
    let root = workspace(&fixture, "");
    let output = fixture.run_in(&root, &["publish"]);
    assert!(!output.status.success());
    let said = text(&output);
    assert!(
        said.contains("the dependency 'Core' is the workspace member acme/core"),
        "{said}"
    );
    // `core` and `plain` go to Ember, and `app` goes nowhere
    assert_eq!(posts(&fixture.ember.1), 2);
    assert!(lines(&fixture.wally.1).is_empty());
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

#[test]
fn a_yank_and_a_deprecation_of_a_private_package_ask_no_mirror() {
    let fixture = fixture("yank-private", "200 OK");
    let manifest = fs::read_to_string(fixture.package.join("ember.toml")).unwrap();
    write(
        &fixture.package.join("ember.toml"),
        &manifest.replace("license =", "visibility = \"private\"\nlicense ="),
    );
    for args in [
        &["yank", "acme/my-lib@1.2.3"][..],
        &["deprecate", "acme/my-lib", "It moved."],
    ] {
        let output = fixture.run(args);
        assert!(output.status.success(), "{}", text(&output));
        assert!(!text(&output).contains("--no-mirrors"), "{}", text(&output));
    }
    assert!(lines(&fixture.wally.1).is_empty());
    assert!(lines(&fixture.pesde.1).is_empty());
}
