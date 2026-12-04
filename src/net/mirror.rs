/*! the calls to a mirror, see [`crate::registry::mirror`]: its token, the
upload, a yank and a deprecation.

Wally and pesde take a GitHub token, and each checks that its own GitHub
OAuth app made the token. So a token of one is no token of the other, and
the Ember token is none of them. */

use crate::error::Error;
use crate::net::auth;
use crate::net::http::{self, error::HttpError};
use crate::registry::index::named_index_url;
use crate::registry::index::wally::VERSION_HEADER;
use crate::registry::mirror::{Kind, Registry};
use crate::sys::paths;
use crate::ui;
use serde::Deserialize;
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

/// where the device flow of GitHub lives.
const GITHUB: &str = "https://github.com";

/// what GitHub adds to the wait when it answers `slow_down`.
const SLOW_DOWN_SECS: u64 = 5;

fn refused(registry: &Registry, reason: impl Into<String>) -> Error {
    Error::Mirror {
        registry: registry.kind.key().to_string(),
        reason: reason.into(),
    }
}

/// the variable that holds the token of a mirror, for CI.
pub fn token_var(kind: Kind) -> &'static str {
    match kind {
        Kind::Wally => "EMBER_WALLY_TOKEN",
        Kind::Pesde => "EMBER_PESDE_TOKEN",
    }
}

/// `~/.ember/mirrors.toml`: `[tokens]`, the URL of an index to its token.
fn store_file() -> Result<PathBuf, Error> {
    Ok(paths::ember_dir()?.join("mirrors.toml"))
}

fn read_store() -> toml::Table {
    store_file()
        .ok()
        .and_then(|file| std::fs::read_to_string(file).ok())
        .and_then(|text| toml::from_str(&text).ok())
        .unwrap_or_default()
}

/// the token that embr keeps for the index `index`.
pub fn stored(index: &str) -> Option<String> {
    read_store()
        .get("tokens")?
        .get(index)?
        .as_str()
        .map(str::to_string)
}

/// keeps `token` for `index`, or forgets it. true when a token came or went.
pub fn store(index: &str, token: Option<&str>) -> Result<bool, Error> {
    let mut table = read_store();
    let tokens = table
        .entry("tokens")
        .or_insert_with(|| toml::Table::new().into());
    /* a `tokens` that is no table holds no token. a new table takes its
    place, so a token that embr says it stored is in the file */
    if !tokens.is_table() {
        *tokens = toml::Table::new().into();
    }
    let tokens = tokens.as_table_mut().expect("made a table above");
    let changed = match token {
        Some(token) => tokens.insert(index.to_string(), token.into()).is_none(),
        None => tokens.remove(index).is_some(),
    };
    let file = store_file()?;
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    // owner-only from the first byte: a write and then a chmod leaves the token readable in between
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut opened = options.open(&file)?;
    // a file from before keeps its mode through `open`, and it is empty here
    auth::restrict_permissions(&file)?;
    opened.write_all(toml::to_string(&table)?.as_bytes())?;
    Ok(changed)
}

/** the token that the registry's own tool keeps: `wally login` writes
`~/.wally/auth.toml`, keyed by the API, and `pesde auth login` writes
`~/.pesde/config.toml`, keyed by the index. a login there is a login for
the same registry and the same use, so embr asks for no second one. pesde
can keep its tokens in the keyring of the system, which embr does not read. */
fn tool_token(registry: &Registry) -> Option<String> {
    // a unit test never reads the files of the person who runs it
    if cfg!(test) {
        return None;
    }
    let home = dirs::home_dir()?;
    let (file, keys) = match registry.kind {
        Kind::Wally => (
            home.join(".wally").join("auth.toml"),
            vec![format!("{}/", registry.api), registry.api.clone()],
        ),
        Kind::Pesde => (
            std::env::var_os("PESDE_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".pesde"))
                .join("config.toml"),
            vec![registry.index.clone()],
        ),
    };
    let table: toml::Table = toml::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
    let tokens = table.get("tokens")?;
    let token = keys.iter().find_map(|key| tokens.get(key)?.as_str())?;
    // pesde keeps the whole header value
    let token = token.strip_prefix("Bearer ").unwrap_or(token).trim();
    (!token.is_empty()).then(|| token.to_string())
}

/** the token for `registry`: the variable of [`token_var`], then embr's
store, then the store of the registry's own tool, then a login in the
browser. CI and a run with no terminal get no login: nobody is there to
approve it. */
pub fn token(registry: &Registry) -> Result<String, Error> {
    let key = registry.kind.key();
    let variable = token_var(registry.kind);
    if let Some(token) = std::env::var(variable)
        .ok()
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
    {
        return Ok(token);
    }
    if let Some(token) = stored(&registry.index) {
        return Ok(token);
    }
    if let Some(token) = tool_token(registry) {
        println!("Using the {key} login that the {key} command stored");
        return Ok(token);
    }
    // CI and a run with no terminal: `CI` is set in GitHub Actions too
    let alone = !ui::can_prompt();
    if alone {
        return Err(refused(
            registry,
            format!("no token; {} first", way_in(registry)),
        ));
    }
    login(registry)
}

/** how to give embr a token for `registry`. `--index wally` and `--index
pesde` name the public index of each, so an index that `[mirrors]` sets
gets the variable alone. */
fn way_in(registry: &Registry) -> String {
    let key = registry.kind.key();
    let variable = token_var(registry.kind);
    if named_index_url(key) == Some(registry.index.as_str()) {
        format!("run `embr auth login --index {key}`, or set {variable}")
    } else {
        format!("set {variable} to a token for {}", registry.index)
    }
}

/// logs in to `registry` in the browser and keeps the token.
pub fn login(registry: &Registry) -> Result<String, Error> {
    let client = registry.oauth_id.as_deref().ok_or_else(|| {
        refused(
            registry,
            format!(
                "{} names no GitHub OAuth app, so embr cannot log in there; set {}",
                registry.index,
                token_var(registry.kind)
            ),
        )
    })?;
    println!("Logging in to {} with GitHub", registry.kind.key());
    let token = device_login(GITHUB, client, &|seconds| {
        std::thread::sleep(Duration::from_secs(seconds))
    })
    .map_err(|reason| refused(registry, reason))?;
    store(&registry.index, Some(&token))?;
    ui::print_success(&format!("Logged in to {}", registry.kind.key()));
    Ok(token)
}

#[derive(Deserialize)]
struct Started {
    device_code: String,
    user_code: String,
    verification_uri: String,
    #[serde(default)]
    interval: u64,
    #[serde(default)]
    expires_in: u64,
}

#[derive(Deserialize)]
struct Polled {
    access_token: Option<String>,
    error: Option<String>,
}

/** GitHub's device flow for the OAuth app `client`: a code that the user
types on github.com, then a poll until they approve. `github` is the base
URL, and `sleep` waits; a test passes its own. Err is the reason. */
fn device_login(github: &str, client: &str, sleep: &dyn Fn(u64)) -> Result<String, String> {
    let post = |path: &str, form: &[(&str, &str)]| {
        http::agent()
            .post(&format!("{github}{path}"))
            .set("User-Agent", http::USER_AGENT)
            .set("Accept", "application/json")
            .send_form(form)
            .map_err(|error| HttpError::from(error).to_string())
    };
    // the scope that `wally login` asks for: the registries read who the user is
    let started: Started = post(
        "/login/device/code",
        &[("client_id", client), ("scope", "read:user")],
    )?
    .into_json()
    .map_err(|error| format!("GitHub gave no device code: {error}"))?;

    println!(
        "Open {} and enter the code {}",
        ui::strip_controls(&started.verification_uri),
        ui::strip_controls(&started.user_code)
    );
    if started.verification_uri.starts_with("https://github.com/") {
        auth::open_browser(&started.verification_uri);
    }

    let mut interval = started.interval.max(1);
    let mut waited = 0;
    let limit = match started.expires_in {
        0 => 900,
        seconds => seconds,
    };
    while waited < limit {
        sleep(interval);
        waited += interval;
        let polled: Polled = post(
            "/login/oauth/access_token",
            &[
                ("client_id", client),
                ("device_code", &started.device_code),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ],
        )?
        .into_json()
        .map_err(|error| format!("GitHub gave no answer to the login: {error}"))?;
        match (polled.access_token, polled.error.as_deref()) {
            (Some(token), _) => return Ok(token),
            (None, Some("authorization_pending")) => {}
            (None, Some("slow_down")) => interval += SLOW_DOWN_SECS,
            (None, Some("access_denied")) => return Err("the login was refused".to_string()),
            (None, Some("expired_token")) => break,
            (None, other) => {
                return Err(format!(
                    "GitHub refused the login: {}",
                    ui::strip_controls(other.unwrap_or("it gave no reason"))
                ));
            }
        }
    }
    Err("the code ran out before the login was approved".to_string())
}

/// what a registry says in an error body: Wally's `message`, pesde's `error`, or text.
fn said(status: u16, body: &str) -> String {
    let field = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|value| {
            ["message", "error"]
                .iter()
                .find_map(|key| value.get(key)?.as_str().map(str::to_string))
        });
    let text = field.unwrap_or_else(|| body.trim().to_string());
    // a proxy's error page is no message
    if text.is_empty() || text.len() > 300 || text.starts_with('<') {
        return format!("it answered HTTP {status}");
    }
    format!("{} (HTTP {status})", ui::strip_controls(&text))
}

/// the status of an answer, or the error of a call that got none.
fn status_of(
    registry: &Registry,
    answer: Result<ureq::Response, ureq::Error>,
) -> Result<(u16, String), Error> {
    match answer {
        Ok(response) => Ok((
            response.status(),
            response.into_string().unwrap_or_default(),
        )),
        Err(ureq::Error::Status(status, response)) => {
            Ok((status, response.into_string().unwrap_or_default()))
        }
        Err(other) => Err(refused(registry, HttpError::from(other).to_string())),
    }
}

/// a request to `registry` with the token. no redirect: the token would go along.
fn request(registry: &Registry, method: &str, path: &str, token: &str) -> ureq::Request {
    http::manual_redirect_agent()
        .request(method, &format!("{}{path}", registry.api))
        .set("User-Agent", http::USER_AGENT)
        .set("Accept", "application/json")
        .set("Authorization", &format!("Bearer {token}"))
}

/** why a registry refused the token or the scope, with the way out. what
the registry said goes first: embr only guesses the cause. */
fn denied(registry: &Registry, status: u16, body: &str) -> Error {
    let said = said(status, body);
    let reason = match status {
        401 => format!("it refused the token: {said}; {}", way_in(registry)),
        403 => format!(
            "this login may not publish under the scope of {}: {said}; the scope belongs to another GitHub account there",
            registry.name
        ),
        _ => said,
    };
    refused(registry, reason)
}

/** sends `archive` to `registry`. false when the registry has the version
already, which a second run of a publish meets and which is no error. */
pub fn publish(registry: &Registry, token: &str, archive: &[u8]) -> Result<bool, Error> {
    let request = match registry.kind {
        Kind::Wally => request(registry, "POST", "/v1/publish", token)
            .set("Wally-Version", VERSION_HEADER)
            .set("Content-Type", "application/zip"),
        Kind::Pesde => {
            request(registry, "POST", "/v1/packages", token).set("Content-Type", "application/gzip")
        }
    };
    let (status, body) = status_of(registry, http::no_redirect(request.send_bytes(archive)))?;
    match status {
        200..300 => Ok(true),
        409 => Ok(false),
        _ => Err(denied(registry, status, &body)),
    }
}

/// `scope/name` as one part of a URL path.
fn encoded(name: &str) -> String {
    name.replace('/', "%2F")
}

/** yanks a version on pesde, or takes the yank back. `target` is a pesde
target, and None is each target of the version. false when the version was
in that state already. Wally has no yank. */
pub fn yank(
    registry: &Registry,
    token: &str,
    version: &semver::Version,
    target: Option<&str>,
    undo: bool,
) -> Result<bool, Error> {
    let path = format!(
        "/v1/packages/{}/{version}/{}/yank",
        encoded(&registry.name),
        target.unwrap_or("all")
    );
    let method = if undo { "DELETE" } else { "PUT" };
    let answer = http::no_redirect(request(registry, method, &path, token).call());
    let (status, body) = status_of(registry, answer)?;
    match status {
        200..300 => Ok(true),
        409 => Ok(false),
        404 => Err(refused(registry, "it has no such version")),
        _ => Err(denied(registry, status, &body)),
    }
}

/** deprecates a whole package on pesde with `reason`, or takes that back
with None. false when the package was in that state already. pesde
deprecates no single version, and Wally deprecates nothing. */
pub fn deprecate(registry: &Registry, token: &str, reason: Option<&str>) -> Result<bool, Error> {
    let path = format!("/v1/packages/{}/deprecate", encoded(&registry.name));
    let answer = match reason {
        Some(reason) => request(registry, "PUT", &path, token).send_string(reason),
        None => request(registry, "DELETE", &path, token).call(),
    };
    let (status, body) = status_of(registry, http::no_redirect(answer))?;
    match status {
        200..300 => Ok(true),
        409 => Ok(false),
        404 => Err(refused(registry, "it has no such package")),
        _ => Err(denied(registry, status, &body)),
    }
}

/// the GitHub login that `token` belongs to.
pub fn whoami(token: &str) -> Result<String, Error> {
    #[derive(Deserialize)]
    struct User {
        login: String,
    }
    let user: User = http::get_json(
        "https://api.github.com/user",
        &[("Authorization", &format!("Bearer {token}"))],
    )?;
    Ok(user.login)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::http::mock;

    fn registry(kind: Kind, api: &str) -> Registry {
        Registry {
            kind,
            index: format!("https://example.com/{}-index", kind.key()),
            api: api.to_string(),
            oauth_id: None,
            name: "acme/my_lib".to_string(),
        }
    }

    #[test]
    fn a_wally_publish_sends_the_zip_with_the_token_and_the_version_header() {
        let (api, log) = mock::serve(|_| mock::reply("200 OK", r#"{"message":"ok"}"#));
        let registry = registry(Kind::Wally, &api);
        assert!(publish(&registry, "gho_wally", b"zipbytes").unwrap());
        let request = log.lock().unwrap()[0].clone();
        assert!(request.starts_with("post /v1/publish "), "{request}");
        assert!(
            request.contains("authorization: bearer gho_wally"),
            "{request}"
        );
        assert!(request.contains("wally-version: 0.3.2"), "{request}");
        assert!(request.ends_with("zipbytes"), "{request}");
    }

    #[test]
    fn a_pesde_publish_goes_to_the_packages_route() {
        let (api, log) = mock::serve(|_| mock::reply("200 OK", "published"));
        assert!(publish(&registry(Kind::Pesde, &api), "gho_pesde", b"tarbytes").unwrap());
        let request = log.lock().unwrap()[0].clone();
        assert!(request.starts_with("post /v1/packages "), "{request}");
        assert!(
            request.contains("authorization: bearer gho_pesde"),
            "{request}"
        );
    }

    #[test]
    fn a_version_that_is_there_is_no_error_and_a_refusal_says_why() {
        let (api, _) = mock::serve(|_| mock::reply("409 Conflict", ""));
        assert!(!publish(&registry(Kind::Pesde, &api), "t", b"x").unwrap());

        let (api, _) = mock::serve(|_| mock::reply("401 Unauthorized", r#"{"message":"no"}"#));
        let mut wally = registry(Kind::Wally, &api);
        let error = publish(&wally, "t", b"x").unwrap_err().to_string();
        assert!(error.contains("EMBER_WALLY_TOKEN"), "{error}");
        assert!(error.contains("no (HTTP 401)"), "{error}");
        // `--index wally` is the public index, and this registry is another one
        assert!(!error.contains("embr auth login"), "{error}");
        wally.index = named_index_url("wally").unwrap().to_string();
        let error = publish(&wally, "t", b"x").unwrap_err().to_string();
        assert!(error.contains("embr auth login --index wally"), "{error}");

        let (api, _) =
            mock::serve(|_| mock::reply("403 Forbidden", r#"{"error":"not a member of acme"}"#));
        let error = publish(&registry(Kind::Pesde, &api), "t", b"x").unwrap_err();
        assert!(
            error.to_string().contains("another GitHub account"),
            "{error}"
        );
        assert!(
            error
                .to_string()
                .contains("not a member of acme (HTTP 403)"),
            "{error}"
        );

        let (api, _) = mock::serve(|_| {
            mock::reply(
                "400 Bad Request",
                r#"{"error":"archive contains forbidden file"}"#,
            )
        });
        let error = publish(&registry(Kind::Pesde, &api), "t", b"x").unwrap_err();
        assert!(
            error
                .to_string()
                .contains("archive contains forbidden file (HTTP 400)"),
            "{error}"
        );

        // a redirect gets no token and no archive: the server that it names gets no request
        let (elsewhere, followed) = mock::serve(|_| mock::reply("200 OK", "{}"));
        let (api, log) = mock::serve(move |_| {
            format!(
                "HTTP/1.1 302 Found\r\nLocation: {elsewhere}/v1/publish\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
        });
        assert!(publish(&registry(Kind::Wally, &api), "t", b"x").is_err());
        assert_eq!(log.lock().unwrap().len(), 1);
        assert!(followed.lock().unwrap().is_empty());
    }

    #[test]
    fn a_yank_and_a_deprecation_use_the_routes_of_pesde() {
        let (api, log) = mock::serve(|_| mock::reply("200 OK", "done"));
        let registry = registry(Kind::Pesde, &api);
        let version = semver::Version::new(1, 2, 3);
        assert!(yank(&registry, "t", &version, Some("roblox"), false).unwrap());
        assert!(yank(&registry, "t", &version, None, true).unwrap());
        assert!(deprecate(&registry, "t", Some("use acme/other")).unwrap());
        assert!(deprecate(&registry, "t", None).unwrap());
        let log = log.lock().unwrap();
        assert!(
            log[0].starts_with("put /v1/packages/acme%2fmy_lib/1.2.3/roblox/yank "),
            "{}",
            log[0]
        );
        assert!(
            log[1].starts_with("delete /v1/packages/acme%2fmy_lib/1.2.3/all/yank "),
            "{}",
            log[1]
        );
        assert!(
            log[2].starts_with("put /v1/packages/acme%2fmy_lib/deprecate "),
            "{}",
            log[2]
        );
        assert!(log[2].ends_with("use acme/other"), "{}", log[2]);
        assert!(
            log[3].starts_with("delete /v1/packages/acme%2fmy_lib/deprecate "),
            "{}",
            log[3]
        );
    }

    #[test]
    fn a_yank_that_changes_nothing_says_so() {
        let (api, _) = mock::serve(|_| mock::reply("409 Conflict", ""));
        let version = semver::Version::new(1, 0, 0);
        assert!(!yank(&registry(Kind::Pesde, &api), "t", &version, None, false).unwrap());
    }

    #[test]
    fn the_device_login_polls_until_github_gives_the_token() {
        let polls = std::sync::atomic::AtomicUsize::new(0);
        let (github, log) = mock::serve(move |request| {
            if request.starts_with("post /login/device/code") {
                return mock::reply(
                    "200 OK",
                    r#"{"device_code":"dev","user_code":"AB-12","verification_uri":"http://localhost/device","interval":5,"expires_in":900}"#,
                );
            }
            match polls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                0 => mock::reply("200 OK", r#"{"error":"authorization_pending"}"#),
                1 => mock::reply("200 OK", r#"{"error":"slow_down"}"#),
                _ => mock::reply("200 OK", r#"{"access_token":"gho_new"}"#),
            }
        });
        let waits = std::sync::Mutex::new(Vec::new());
        let token = device_login(&github, "client-id", &|seconds| {
            waits.lock().unwrap().push(seconds)
        })
        .unwrap();
        assert_eq!(token, "gho_new");
        // `slow_down` adds five seconds
        assert_eq!(*waits.lock().unwrap(), [5, 5, 10]);
        let log = log.lock().unwrap();
        assert!(log[0].contains("client_id=client-id"), "{}", log[0]);
        assert!(log[1].contains("device_code=dev"), "{}", log[1]);
    }

    #[test]
    fn the_device_login_stops_on_a_refusal() {
        let (github, _) = mock::serve(|request| {
            if request.starts_with("post /login/device/code") {
                return mock::reply(
                    "200 OK",
                    r#"{"device_code":"dev","user_code":"AB-12","verification_uri":"http://localhost/device","interval":1}"#,
                );
            }
            mock::reply("200 OK", r#"{"error":"access_denied"}"#)
        });
        let error = device_login(&github, "client-id", &|_| {}).unwrap_err();
        assert_eq!(error, "the login was refused");
    }

    #[test]
    fn the_store_keeps_and_forgets_a_token() {
        let index = "https://example.com/store-test-index";
        store(index, Some("gho_kept")).unwrap();
        assert_eq!(stored(index).as_deref(), Some("gho_kept"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(store_file().unwrap())
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert!(store(index, None).unwrap());
        assert_eq!(stored(index), None);
        assert!(!store(index, None).unwrap());

        // a `tokens` that is no table does not swallow a token
        std::fs::write(store_file().unwrap(), "tokens = 5\n").unwrap();
        store(index, Some("gho_again")).unwrap();
        assert_eq!(stored(index).as_deref(), Some("gho_again"));
        store(index, None).unwrap();
    }
}
