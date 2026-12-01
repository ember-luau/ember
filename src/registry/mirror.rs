/*! `[mirrors]`: `embr publish` sends each version to Wally and pesde too.

A project on Wally or pesde cannot install an Ember package, so an author
who publishes to Ember alone loses those projects. A mirror is the same
version on the other registry, in that registry's own format: its manifest,
its archive, its names, and requires that fit its folder layout.

Ember stays the source. The Ember upload goes first, and a mirror gets only
what Ember took. Each check that can fail runs before any upload, because
no registry here takes a version back.

Forest copies each open-source Wally release on its own, under the same
name. So `forest = true` sends nothing and needs `wally`. */

use crate::error::Error;
use crate::project::manifest::{
    DEFAULT_INDEX_URL, Dependency, Environment, Language, Manifest, Package, Target, Visibility,
    is_manifest, parse_version_req, split_package_name,
};
use crate::project::{package, requires};
use crate::registry::index::{Index, Refresh, named_index_url};
use crate::registry::pack;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

/// the keys that `[mirrors]` takes.
pub const KEYS: [&str; 3] = ["wally", "pesde", "forest"];

/// Wally's public registry refuses a larger archive.
const WALLY_MAX_BYTES: usize = 2 * 1024 * 1024;

/// pesde's default cap on an archive. an index can set another in its config.
const PESDE_MAX_BYTES: usize = 4 * 1024 * 1024;

/// files that pesde refuses in an archive, by name at any depth.
const PESDE_FORBIDDEN: [&str; 5] = [
    "default.project.json",
    "foreman.toml",
    "aftman.toml",
    "rokit.toml",
    ".DS_Store",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Wally,
    Pesde,
}

impl Kind {
    pub fn key(self) -> &'static str {
        match self {
            Kind::Wally => "wally",
            Kind::Pesde => "pesde",
        }
    }
}

/// a registry that this package also goes to.
#[derive(Debug, Clone)]
pub struct Registry {
    pub kind: Kind,
    /// the URL of its index.
    pub index: String,
    /// the base URL of its API, with no `/` at the end.
    pub api: String,
    /// the GitHub OAuth app whose tokens it takes.
    pub oauth_id: Option<String>,
    /// the name of the package there.
    pub name: String,
}

/// one archive for one registry, ready to send.
pub struct Upload {
    pub registry: Registry,
    /// the ID of the Ember target that it is made from.
    pub source: String,
    /// what the registry files it under: a Wally realm or a pesde target.
    pub slot: &'static str,
    pub archive: Vec<u8>,
}

fn refused(registry: &str, reason: impl Into<String>) -> Error {
    Error::Mirror {
        registry: registry.to_string(),
        reason: reason.into(),
    }
}

/** the registries under `[mirrors]` that are on. an unlisted or private
package has none: a mirror is public, and no registry takes a version
back. */
pub fn registries(manifest: &Manifest) -> Result<Vec<Registry>, Error> {
    let on = |key: &str| manifest.mirrors.get(key).filter(|mirror| mirror.is_on());
    if manifest.mirrors.values().all(|mirror| !mirror.is_on()) {
        return Ok(Vec::new());
    }
    let package = manifest.package.as_ref().ok_or(Error::PackageMissing)?;
    if matches!(
        package.visibility,
        Some(Visibility::Unlisted | Visibility::Private)
    ) {
        return Err(refused(
            "another registry",
            format!(
                "{} is not public on Ember, and a mirror is public; remove [mirrors] or pass --no-mirrors",
                package.name
            ),
        ));
    }
    if on("forest").is_some() && on("wally").is_none() {
        return Err(refused(
            "forest",
            "Forest copies each open-source Wally release on its own, and embr sends nothing there; add `wally = true` to [mirrors]",
        ));
    }

    let mut found = Vec::new();
    for kind in [Kind::Wally, Kind::Pesde] {
        let Some(mirror) = on(kind.key()) else {
            continue;
        };
        let index = match mirror.index() {
            Some(index) => index.to_string(),
            None => named_index_url(kind.key())
                .expect("embr knows the index of each mirror kind")
                .to_string(),
        };
        let opened = Index::open(&index, Refresh::Ttl)?;
        let (api, oauth_id) = match opened.publish_endpoint() {
            Some((wally, api, oauth_id)) if wally == (kind == Kind::Wally) => (
                api.trim_end_matches('/').to_string(),
                oauth_id.map(str::to_string),
            ),
            _ => {
                return Err(refused(
                    kind.key(),
                    format!("{index} is not a {} index with an API", kind.key()),
                ));
            }
        };
        found.push(Registry {
            kind,
            name: name_on(kind, &package.name, mirror.name())?,
            index,
            api,
            oauth_id,
        });
    }
    Ok(found)
}

/** the name of the Ember package `name` on a registry of `kind`. `given` is
the `name` of the `[mirrors]` entry. without it the name keeps its letters:
Wally takes no `_` and pesde takes no `-`, so one becomes the other. */
pub fn name_on(kind: Kind, name: &str, given: Option<&str>) -> Result<String, Error> {
    let mapped = match (given, kind) {
        (Some(given), _) => given.to_string(),
        (None, Kind::Wally) => name.replace('_', "-"),
        (None, Kind::Pesde) => name.replace('-', "_"),
    };
    let bad = |rule: &str| {
        refused(
            kind.key(),
            format!(
                "'{mapped}' is no name there: {rule}; set `{} = {{ name = \"scope/name\" }}` under [mirrors]",
                kind.key()
            ),
        )
    };
    let Ok((scope, short)) = split_package_name(&mapped) else {
        return Err(bad("a name is scope/name in lowercase"));
    };
    match kind {
        Kind::Wally => {
            if [scope, short]
                .iter()
                .any(|part| part.len() > 64 || part.contains('_'))
            {
                return Err(bad(
                    "each part has lowercase letters, digits and `-`, and at most 64 characters",
                ));
            }
        }
        Kind::Pesde => {
            let fits = |part: &str, least: usize| {
                (least..=32).contains(&part.len())
                    && !part.contains('-')
                    && !part.starts_with('_')
                    && !part.ends_with('_')
                    && !part.bytes().all(|byte| byte.is_ascii_digit())
            };
            if !fits(scope, 3) || !fits(short, 1) {
                return Err(bad(
                    "each part has lowercase letters, digits and `_`, a scope has 3 to 32 characters and a name 1 to 32",
                ));
            }
        }
    }
    Ok(mapped)
}

/// the pesde name of an environment. None when pesde has no such target.
fn pesde_kind(environment: Environment) -> Option<&'static str> {
    match environment {
        Environment::Roblox => Some("roblox"),
        Environment::Server => Some("roblox_server"),
        Environment::Lune => Some("lune"),
        Environment::Luau => Some("luau"),
        Environment::Lute | Environment::Seal | Environment::Zune => None,
    }
}

/** the pesde targets that hold the Ember target `id` of a package with
`targets`, for a yank: `roblox-alloy` is `roblox`, and a portable target
with no Roblox target beside it is `luau` and `roblox`, see [`slots`].
empty when pesde has no such target. */
pub fn pesde_targets(targets: &[Target], id: &str) -> Vec<&'static str> {
    let environment = id.split('-').next().unwrap_or(id);
    let Some(kind) = Environment::from_embr(environment)
        .ok()
        .and_then(pesde_kind)
    else {
        return Vec::new();
    };
    let copy = kind == "luau" && pick(targets, Environment::Roblox).is_none();
    if copy {
        vec![kind, "roblox"]
    } else {
        vec![kind]
    }
}

/// the target for `environment`, the one in Luau before one in another language.
fn pick(targets: &[Target], environment: Environment) -> Option<usize> {
    targets
        .iter()
        .enumerate()
        .filter(|(_, target)| target.environment == environment)
        .min_by_key(|(_, target)| !target.language.is_luau())
        .map(|(position, _)| position)
}

/** what goes to a registry of `kind`: the position of a target, the
environment that it is sent as, and the slot.

Wally keys a version by nothing else, so it gets one target: the Roblox
one, else the portable one, else the server one. pesde keys a version by
its target. A pesde Roblox project cannot use a `luau` package, so a
portable target with no Roblox target beside it also goes out as `roblox`;
the last part says so. */
fn slots(kind: Kind, targets: &[Target]) -> Vec<(usize, Environment, &'static str, bool)> {
    match kind {
        Kind::Wally => [Environment::Roblox, Environment::Luau, Environment::Server]
            .into_iter()
            .find_map(|environment| {
                let realm = match environment {
                    Environment::Server => "server",
                    _ => "shared",
                };
                Some((pick(targets, environment)?, environment, realm, false))
            })
            .into_iter()
            .collect(),
        Kind::Pesde => {
            let mut found: Vec<_> = Environment::ALL
                .into_iter()
                .filter_map(|environment| {
                    let slot = pesde_kind(environment)?;
                    Some((pick(targets, environment)?, environment, slot, false))
                })
                .collect();
            if pick(targets, Environment::Roblox).is_none()
                && let Some(portable) = pick(targets, Environment::Luau)
            {
                found.push((portable, Environment::Roblox, "roblox", true));
            }
            found
        }
    }
}

/// a dependency as a mirror names it.
struct Mapped {
    alias: String,
    peer: bool,
    name: String,
    /// a semver requirement, `*` for the latest.
    req: String,
    /// the Wally index of a Wally package that a pesde package depends on.
    wally_index: Option<String>,
    /// the environment of the version that the mirror has. None when embr did not look.
    environment: Option<Environment>,
}

/** the dependencies and the peers of `manifest` for `registry`. a peer has
no table on Wally, so it is a dependency there. a dev dependency stays
home: nobody who installs the package gets it.

Each one must be on the mirror, or the mirrored package does not install.
An Ember dependency is taken to be mirrored under the name that
[`name_on`] gives. `local` holds the aliases of workspace members, which
this same run publishes, so the mirror may not have them yet. */
fn map_dependencies(
    manifest: &Manifest,
    registry: &Registry,
    environment: Environment,
    local: &BTreeSet<String>,
    opened: &mut BTreeMap<String, Index>,
) -> Result<Vec<Mapped>, Error> {
    let key = registry.kind.key();
    let wally_index = named_index_url("wally").expect("embr knows Wally's index");
    let mut mapped = Vec::new();
    let tables = [
        (false, &manifest.dependencies),
        (true, &manifest.peer_dependencies),
    ];
    for (peer, table) in tables {
        for (alias, dependency) in table {
            let Dependency::Registry {
                name,
                version,
                index,
                target,
                ..
            } = dependency
            else {
                continue;
            };
            let origin = index.as_deref().unwrap_or(DEFAULT_INDEX_URL);
            let (name, at, foreign) = if origin == DEFAULT_INDEX_URL {
                (
                    name_on(registry.kind, name, None)?,
                    registry.index.as_str(),
                    false,
                )
            } else if origin.trim_end_matches('/') == registry.index.trim_end_matches('/') {
                (name.clone(), registry.index.as_str(), false)
            } else if registry.kind == Kind::Pesde && origin == wally_index {
                (name.clone(), origin, true)
            } else {
                return Err(refused(
                    key,
                    format!(
                        "the dependency '{alias}' comes from {origin}, and a package there cannot depend on that index"
                    ),
                ));
            };
            let parsed = parse_version_req(version)?;
            let req = if parsed == semver::VersionReq::STAR {
                "*".to_string()
            } else {
                version.clone()
            };

            // ponytail: a member keeps the default spelling here. read the
            // member's own `[mirrors] name` when a workspace needs another one
            let found = if local.contains(alias) {
                target
                    .as_deref()
                    .and_then(|target| Environment::from_embr(target).ok())
            } else {
                let look = |index: &Index| {
                    index.resolve(&name, &parsed, Some((environment, Language::Luau)), &[])
                };
                if !opened.contains_key(at) {
                    opened.insert(at.to_string(), Index::open(at, Refresh::Ttl)?);
                }
                let mut result = look(&opened[at]);
                // the mirror may have it since the cache was read
                if result.is_err() && opened[at].ttl_skipped() {
                    opened.insert(at.to_string(), Index::open(at, Refresh::Force)?);
                    result = look(&opened[at]);
                }
                let resolved = result.map_err(|error| {
                    refused(
                        key,
                        format!(
                            "the dependency '{alias}' must be there as {name} {req}, or the mirrored package does not install ({error}); mirror that package first, or pass --no-mirrors"
                        ),
                    )
                })?;
                resolved.environment
            };

            let fits = match (registry.kind, found) {
                (_, None) => true,
                (Kind::Wally, Some(found)) => {
                    environment == Environment::Server || found != Environment::Server
                }
                // pesde links a Wally package into any Roblox project
                (Kind::Pesde, Some(_)) if foreign => true,
                (Kind::Pesde, Some(found)) => {
                    found == environment
                        || (environment == Environment::Server && found == Environment::Roblox)
                        || (environment == Environment::Lune && found == Environment::Luau)
                }
            };
            if !fits {
                return Err(refused(
                    key,
                    format!(
                        "the dependency '{alias}' is {name} for {} there, and a {environment} package cannot use it",
                        found.map_or("another target", Environment::as_str)
                    ),
                ));
            }
            mapped.push(Mapped {
                alias: alias.clone(),
                peer,
                name,
                req,
                wally_index: foreign.then(|| at.to_string()),
                environment: found,
            });
        }
    }
    Ok(mapped)
}

/** the file that `main` names, relative to the package, with `/` between
its parts, and whether it is an init file. `main` may name the file or the
folder of an init file. */
fn entry_file(root: &Path, main: &str) -> Option<(String, bool)> {
    let entry = package::normalize_entry(main);
    let folder = entry.is_empty() || root.join(&entry).is_dir();
    let stem = match (folder, entry.is_empty()) {
        (true, true) => "init".to_string(),
        (true, false) => format!("{entry}/init"),
        (false, _) => entry,
    };
    ["luau", "lua"]
        .iter()
        .map(|extension| format!("{stem}.{extension}"))
        .find(|file| root.join(file).is_file())
        .map(|file| (file, folder))
}

/// the folder parts of `path`, which has `/` between its parts.
fn parts(path: &str) -> Vec<String> {
    Path::new(path)
        .components()
        .filter_map(|part| match part {
            Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            Component::ParentDir => Some("..".to_string()),
            _ => None,
        })
        .collect()
}

/** points a require of one of the package's nested links at the place
where a mirror puts the dependency.

embr links the dependencies of a package inside it, at
`packages/<environment>/<alias>`. Wally and pesde link them beside it. So
`require("./packages/roblox/Promise")` finds nothing there. `beside` is the
folder that holds the links on the mirror, relative to the package, and
may start with `..`. `file` is the file that holds the require. Any other
require stays as it is. */
fn retarget(path: &str, file: &Path, aliases: &[&str], beside: &[String]) -> Option<String> {
    let segments: Vec<&str> = path.split('/').collect();
    let [prefix @ .., "packages", folder, alias] = segments.as_slice() else {
        return None;
    };
    let known = *folder == "shared"
        || Environment::ALL
            .iter()
            .any(|environment| environment.dir_name() == *folder);
    if !known
        || !aliases.contains(alias)
        || prefix.is_empty()
        || !prefix
            .iter()
            .all(|part| matches!(*part, "." | ".." | "@self"))
    {
        return None;
    }

    /* where `./` of the file points: its folder, and for an init file the
    folder above, because an init file is its folder's module */
    let mut anchor = parts(&pack::tar_path(file.parent().unwrap_or(Path::new(""))));
    let init = file
        .file_stem()
        .is_some_and(|stem| stem.eq_ignore_ascii_case("init"));
    if init && anchor.pop().is_none() {
        anchor.push("..".to_string());
    }
    let mut target: Vec<String> = beside.to_vec();
    target.push((*alias).to_string());

    let shared = anchor
        .iter()
        .zip(&target)
        .take_while(|(left, right)| left == right)
        .count();
    let (up, down) = (&anchor[shared..], &target[shared..]);
    // a file above the package cannot name a folder below it by going up
    if up.iter().any(|part| part == "..") {
        return None;
    }
    let mut written = if up.is_empty() && down.first().is_none_or(|part| part != "..") {
        "./".to_string()
    } else {
        "../".repeat(up.len())
    };
    written.push_str(&down.join("/"));
    Some(written)
}

/** the bytes of a packed `file` for a mirror. a Luau file gets its nested
link requires moved, see [`retarget`]. None for `beside` moves nothing. */
fn contents(
    root: &Path,
    file: &Path,
    aliases: &[&str],
    beside: Option<&[String]>,
) -> Result<Vec<u8>, Error> {
    let bytes = std::fs::read(root.join(file))?;
    let luau = file
        .extension()
        .is_some_and(|extension| extension == "luau" || extension == "lua");
    let (Some(beside), true, false) = (beside, luau, aliases.is_empty()) else {
        return Ok(bytes);
    };
    let Ok(source) = std::str::from_utf8(&bytes) else {
        return Ok(bytes);
    };
    Ok(
        match requires::map_string_requires(source, |path| retarget(path, file, aliases, beside)) {
            Some((moved, _)) => moved.into_bytes(),
            None => bytes,
        },
    )
}

/// `key = value` in `table` when there is a value.
fn set(table: &mut toml::Table, key: &str, value: Option<&str>) {
    if let Some(value) = value {
        table.insert(key.to_string(), value.into());
    }
}

fn wally_manifest(
    package: &Package,
    registry: &Registry,
    realm: &str,
    dependencies: &[Mapped],
) -> Result<String, Error> {
    let mut table = toml::Table::new();
    table.insert("name".to_string(), registry.name.as_str().into());
    table.insert("version".to_string(), package.version.as_str().into());
    table.insert("registry".to_string(), registry.index.as_str().into());
    table.insert("realm".to_string(), realm.into());
    set(&mut table, "description", package.description.as_deref());
    set(&mut table, "license", package.license.as_deref());
    set(&mut table, "homepage", package.homepage.as_deref());
    set(&mut table, "repository", package.repository.as_deref());
    if !package.authors.is_empty() {
        table.insert("authors".to_string(), package.authors.clone().into());
    }

    let mut shared = toml::Table::new();
    let mut server = toml::Table::new();
    for dependency in dependencies {
        let into = match dependency.environment {
            Some(Environment::Server) => &mut server,
            _ => &mut shared,
        };
        into.insert(
            dependency.alias.clone(),
            format!("{}@{}", dependency.name, dependency.req).into(),
        );
    }
    let mut manifest = toml::Table::new();
    manifest.insert("package".to_string(), table.into());
    if !shared.is_empty() {
        manifest.insert("dependencies".to_string(), shared.into());
    }
    if !server.is_empty() {
        manifest.insert("server-dependencies".to_string(), server.into());
    }
    Ok(toml::to_string(&manifest)?)
}

fn pesde_manifest(
    package: &Package,
    registry: &Registry,
    slot: &str,
    lib: &str,
    top_level: &BTreeSet<String>,
    build_files: Option<Vec<String>>,
    dependencies: &[Mapped],
) -> Result<String, Error> {
    let mut manifest = toml::Table::new();
    manifest.insert("name".to_string(), registry.name.as_str().into());
    manifest.insert("version".to_string(), package.version.as_str().into());
    set(&mut manifest, "description", package.description.as_deref());
    set(&mut manifest, "license", package.license.as_deref());
    // pesde refuses a repository that is no URL
    set(
        &mut manifest,
        "repository",
        package
            .repository
            .as_deref()
            .filter(|url| url.starts_with("https://") || url.starts_with("http://")),
    );
    if !package.authors.is_empty() {
        manifest.insert("authors".to_string(), package.authors.clone().into());
    }
    manifest.insert(
        "includes".to_string(),
        top_level.iter().cloned().collect::<Vec<_>>().into(),
    );

    let mut target = toml::Table::new();
    target.insert("environment".to_string(), slot.into());
    target.insert("lib".to_string(), lib.into());
    if let Some(build_files) = build_files {
        target.insert("build_files".to_string(), build_files.into());
    }
    manifest.insert("target".to_string(), target.into());

    let mut plain = toml::Table::new();
    let mut peers = toml::Table::new();
    for dependency in dependencies {
        let mut entry = toml::Table::new();
        let named = match &dependency.wally_index {
            Some(_) => "wally",
            None => "name",
        };
        entry.insert(named.to_string(), dependency.name.as_str().into());
        entry.insert("version".to_string(), dependency.req.as_str().into());
        entry.insert(
            "index".to_string(),
            dependency
                .wally_index
                .as_deref()
                .unwrap_or(&registry.index)
                .into(),
        );
        if dependency.wally_index.is_none()
            && let Some(kind) = dependency.environment.and_then(pesde_kind)
        {
            entry.insert("target".to_string(), kind.into());
        }
        let into = if dependency.peer {
            &mut peers
        } else {
            &mut plain
        };
        into.insert(dependency.alias.clone(), entry.into());
    }
    if !plain.is_empty() {
        manifest.insert("dependencies".to_string(), plain.into());
    }
    if !peers.is_empty() {
        manifest.insert("peer_dependencies".to_string(), peers.into());
    }
    Ok(toml::to_string(&manifest)?)
}

/// the zip that Wally takes: the files at its root, `wally.toml` among them.
fn wally_archive(
    root: &Path,
    manifest: &Manifest,
    registry: &Registry,
    realm: &str,
    dependencies: &[Mapped],
) -> Result<Vec<u8>, Error> {
    let package = manifest.package.as_ref().ok_or(Error::PackageMissing)?;
    let target = manifest.target().ok_or(Error::PackageMissing)?;
    let (_, short) = split_package_name(&registry.name)?;
    let files = pack::packed_files(root, manifest)?;
    let project_file = Path::new("default.project.json");

    /* Rojo makes the package one module: the folder of the entry, or the
    file. Wally links the dependencies beside that module. a project file
    that the package ships decides, and gets the package's name as Wally
    gives it */
    let (project, module) = if files.iter().any(|file| file == project_file) {
        let mut project: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join(project_file))?)?;
        if !project.is_object() {
            return Err(refused("wally", "default.project.json holds no object"));
        }
        project["name"] = short.into();
        let module = project["tree"]["$path"].as_str().map(str::to_string);
        (Some(project), module)
    } else {
        let main = target.main.as_deref().unwrap_or("");
        let (entry, init) = entry_file(root, main).ok_or_else(|| {
            refused(
                "wally",
                "the target needs a `main` that names a Luau file, the module that a Wally project requires",
            )
        })?;
        let module = match init {
            true => entry.rsplit_once('/').map_or("", |(folder, _)| folder),
            false => entry.as_str(),
        }
        .to_string();
        let project = (!module.is_empty())
            .then(|| serde_json::json!({ "name": short, "tree": { "$path": module } }));
        (project, Some(module))
    };
    let beside = module.map(|module| {
        let mut beside = parts(&module);
        if beside.pop().is_none() {
            beside.push("..".to_string());
        }
        beside
    });
    let aliases: Vec<&str> = dependencies.iter().map(|d| d.alias.as_str()).collect();

    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    for file in &files {
        if file == project_file || file == Path::new("wally.toml") {
            continue;
        }
        writer.start_file(pack::tar_path(file), options)?;
        if is_manifest(file) {
            writer.write_all(toml::to_string(manifest)?.as_bytes())?;
        } else {
            writer.write_all(&contents(root, file, &aliases, beside.as_deref())?)?;
        }
    }
    writer.start_file("wally.toml", options)?;
    writer.write_all(wally_manifest(package, registry, realm, dependencies)?.as_bytes())?;
    if let Some(project) = project {
        writer.start_file("default.project.json", options)?;
        writer.write_all(serde_json::to_string_pretty(&project)?.as_bytes())?;
    }
    let archive = writer.finish()?.into_inner();
    if archive.len() > WALLY_MAX_BYTES {
        return Err(refused(
            "wally",
            format!(
                "the archive is {} KiB, and Wally takes at most {} KiB",
                archive.len().div_ceil(1024),
                WALLY_MAX_BYTES / 1024
            ),
        ));
    }
    Ok(archive)
}

/// the gzipped tar that pesde takes, `pesde.toml` at its root.
fn pesde_archive(
    root: &Path,
    manifest: &Manifest,
    registry: &Registry,
    slot: &str,
    dependencies: &[Mapped],
) -> Result<Vec<u8>, Error> {
    let package = manifest.package.as_ref().ok_or(Error::PackageMissing)?;
    let target = manifest.target().ok_or(Error::PackageMissing)?;
    let (lib, _) = entry_file(root, target.main.as_deref().unwrap_or("")).ok_or_else(|| {
        refused(
            "pesde",
            "the target needs a `main` that names a Luau file, the `lib` of a pesde package",
        )
    })?;
    let files: Vec<PathBuf> = pack::packed_files(root, manifest)?
        .into_iter()
        .filter(|file| {
            file != Path::new("pesde.toml")
                && !file
                    .file_name()
                    .is_some_and(|name| PESDE_FORBIDDEN.iter().any(|forbidden| name == *forbidden))
        })
        .collect();
    let first = |file: &Path| {
        file.iter()
            .next()
            .map(|part| part.to_string_lossy().into_owned())
    };
    let mut top_level: BTreeSet<String> = files.iter().filter_map(|file| first(file)).collect();
    top_level.insert("pesde.toml".to_string());

    /* the files that a sync tool puts into the Roblox place. the folder of
    the entry, as `pesde publish` adds it. an entry at the root has its
    modules beside it, so each folder and each Luau file there goes in */
    let roblox = matches!(slot, "roblox" | "roblox_server");
    let build_files = roblox.then(|| match lib.split_once('/') {
        Some((folder, _)) => vec![folder.to_string()],
        None => files
            .iter()
            .filter(|file| {
                file.components().count() > 1
                    || file
                        .extension()
                        .is_some_and(|extension| extension == "luau" || extension == "lua")
            })
            .filter_map(|file| first(file))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
    });

    let aliases: Vec<&str> = dependencies.iter().map(|d| d.alias.as_str()).collect();
    let beside = ["..".to_string()];
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::best(),
    ));
    let mut append = |name: &str, bytes: &[u8]| {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append_data(&mut header, name, bytes)
    };
    for file in &files {
        if is_manifest(file) {
            append(&pack::tar_path(file), toml::to_string(manifest)?.as_bytes())?;
        } else {
            append(
                &pack::tar_path(file),
                &contents(root, file, &aliases, Some(&beside))?,
            )?;
        }
    }
    let written = pesde_manifest(
        package,
        registry,
        slot,
        &lib,
        &top_level,
        build_files,
        dependencies,
    )?;
    append("pesde.toml", written.as_bytes())?;
    let archive = builder.into_inner()?.finish()?;
    if archive.len() > PESDE_MAX_BYTES {
        return Err(refused(
            "pesde",
            format!(
                "the archive is {} KiB, and pesde takes at most {} KiB",
                archive.len().div_ceil(1024),
                PESDE_MAX_BYTES / 1024
            ),
        ));
    }
    Ok(archive)
}

/** packs each archive that goes to `registries`, and gives the lines that
say what does not go. it sends nothing. `manifest` is the one that the
Ember archive holds, with its `targets` taken out into `targets`; it comes
back that way. `local` is as for [`map_dependencies`]. */
pub fn prepare(
    root: &Path,
    manifest: &mut Manifest,
    targets: &[Target],
    registries: &[Registry],
    local: &BTreeSet<String>,
) -> Result<(Vec<Upload>, Vec<String>), Error> {
    let mut uploads = Vec::new();
    let mut notes = Vec::new();
    let mut opened = BTreeMap::new();
    if manifest.mirrors.get("forest").is_some_and(|m| m.is_on()) {
        notes.push(
            "Forest copies each open-source Wally release on its own, so embr sends nothing there"
                .to_string(),
        );
    }
    for registry in registries {
        let key = registry.kind.key();
        let chosen = slots(registry.kind, targets);
        if chosen.is_empty() {
            return Err(refused(
                key,
                match registry.kind {
                    Kind::Wally => {
                        "Wally takes a roblox, roblox_server or portable target, and this package has none"
                    }
                    Kind::Pesde => {
                        "pesde takes a roblox, roblox_server, lune or portable target, and this package has none"
                    }
                },
            ));
        }
        for (position, target) in targets.iter().enumerate() {
            if !chosen.iter().any(|(taken, ..)| *taken == position) {
                notes.push(format!(
                    "The target {} does not go to {key}: it has no place for it",
                    target.id()
                ));
            }
        }
        for (position, environment, slot, copy) in chosen {
            manifest.targets = vec![targets[position].clone()];
            let result = map_dependencies(manifest, registry, environment, local, &mut opened)
                .and_then(|dependencies| match registry.kind {
                    Kind::Wally => wally_archive(root, manifest, registry, slot, &dependencies),
                    Kind::Pesde => pesde_archive(root, manifest, registry, slot, &dependencies),
                });
            manifest.targets.clear();
            match result {
                Ok(archive) => uploads.push(Upload {
                    registry: registry.clone(),
                    source: targets[position].id(),
                    slot,
                    archive,
                }),
                // the copy is a favour to Roblox projects, so it never stops a publish
                Err(error) if copy => notes.push(format!(
                    "The portable target does not also go to {key} as {slot}: {error}"
                )),
                Err(error) => return Err(error),
            }
        }
    }
    Ok((uploads, notes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Read;

    fn registry(kind: Kind, name: &str) -> Registry {
        Registry {
            kind,
            index: format!("https://example.com/{}-index", kind.key()),
            api: "https://api.example.com".to_string(),
            oauth_id: None,
            name: name.to_string(),
        }
    }

    /// a package with a dependency under the alias `Signal`, in a scratch folder.
    fn package(name: &str, main: &str, files: &[(&str, &str)]) -> (PathBuf, Manifest) {
        let root = std::env::temp_dir().join(format!("embr-test-mirror-{name}"));
        let _ = fs::remove_dir_all(&root);
        let text = format!(
            "[package]\nname = \"acme/my-lib\"\nversion = \"1.2.3\"\nlicense = \"MIT\"\n\
             description = \"a library\"\nauthors = [\"acme\"]\n\
             repository = \"https://github.com/acme/my-lib\"\n\n\
             [target]\nenvironment = \"roblox\"\nmain = \"{main}\"\n"
        );
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("ember.toml"), &text).unwrap();
        for (path, source) in files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, source).unwrap();
        }
        (root, Manifest::parse(&text).unwrap())
    }

    fn signal() -> Vec<Mapped> {
        vec![Mapped {
            alias: "Signal".to_string(),
            peer: false,
            name: "acme/signal".to_string(),
            req: "^2.0.0".to_string(),
            wally_index: None,
            environment: Some(Environment::Roblox),
        }]
    }

    fn zip_files(archive: Vec<u8>) -> BTreeMap<String, String> {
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

    fn tar_files(archive: Vec<u8>) -> BTreeMap<String, String> {
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(archive.as_slice()));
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
    fn a_name_takes_the_spelling_of_the_mirror() {
        assert_eq!(
            name_on(Kind::Wally, "acme/my_lib", None).unwrap(),
            "acme/my-lib"
        );
        assert_eq!(
            name_on(Kind::Pesde, "acme/my-lib", None).unwrap(),
            "acme/my_lib"
        );
        // the name of the entry wins
        assert_eq!(
            name_on(Kind::Pesde, "ab/lib", Some("abc_studio/lib")).unwrap(),
            "abc_studio/lib"
        );
        // a pesde scope has three characters or more, and no name is all digits
        assert!(name_on(Kind::Pesde, "ab/lib", None).is_err());
        assert!(name_on(Kind::Pesde, "acme/123", None).is_err());
        assert!(name_on(Kind::Pesde, "acme/lib", Some("acme/my-lib")).is_err());
        assert!(name_on(Kind::Wally, "acme/lib", Some("acme/my_lib")).is_err());
        assert!(name_on(Kind::Wally, "acme/lib", Some("Acme/Lib")).is_err());
    }

    #[test]
    fn each_mirror_gets_the_targets_that_it_has_a_place_for() {
        let targets = |text: &str| -> Vec<Target> {
            let manifest = Manifest::parse(text).unwrap();
            manifest.targets().to_vec()
        };
        let slot = |kind, targets: &[Target]| -> Vec<(String, &'static str)> {
            slots(kind, targets)
                .into_iter()
                .map(|(position, _, slot, _)| (targets[position].id(), slot))
                .collect()
        };
        let both = targets(
            "[[target]]\nenvironment = \"roblox\"\nlanguage = \"alloy\"\n\n\
             [[target]]\nenvironment = \"roblox\"\n\n[[target]]\nenvironment = \"lune\"\n\n\
             [[target]]\nenvironment = \"zune\"\n",
        );
        // Wally has one place, and Luau comes before another language
        assert_eq!(slot(Kind::Wally, &both), [("roblox".to_string(), "shared")]);
        assert_eq!(
            slot(Kind::Pesde, &both),
            [
                ("roblox".to_string(), "roblox"),
                ("lune".to_string(), "lune")
            ]
        );

        let portable = targets("[target]\nenvironment = \"portable\"\n");
        assert_eq!(
            slot(Kind::Wally, &portable),
            [("luau".to_string(), "shared")]
        );
        // a pesde Roblox project cannot use a luau package, so it goes out twice
        assert_eq!(
            slot(Kind::Pesde, &portable),
            [("luau".to_string(), "luau"), ("luau".to_string(), "roblox")]
        );

        let server = targets("[target]\nenvironment = \"roblox_server\"\n");
        assert_eq!(
            slot(Kind::Wally, &server),
            [("roblox_server".to_string(), "server")]
        );
        assert!(slots(Kind::Wally, &targets("[target]\nenvironment = \"lune\"\n")).is_empty());
    }

    #[test]
    fn a_yank_names_each_pesde_target_of_an_ember_target() {
        let portable = Manifest::parse("[target]\nenvironment = \"portable\"\n").unwrap();
        assert_eq!(
            pesde_targets(portable.targets(), "luau"),
            ["luau", "roblox"]
        );
        let both = Manifest::parse(
            "[[target]]\nenvironment = \"portable\"\n\n[[target]]\nenvironment = \"roblox\"\nlanguage = \"alloy\"\n",
        )
        .unwrap();
        assert_eq!(pesde_targets(both.targets(), "luau"), ["luau"]);
        assert_eq!(pesde_targets(both.targets(), "roblox-alloy"), ["roblox"]);
        assert_eq!(
            pesde_targets(both.targets(), "roblox_server"),
            ["roblox_server"]
        );
        assert!(pesde_targets(both.targets(), "zune").is_empty());
    }

    #[test]
    fn a_nested_link_require_moves_beside_the_package() {
        let aliases = ["Signal"];
        let at = |file: &str, path: &str, beside: &[&str]| {
            let beside: Vec<String> = beside.iter().map(|part| part.to_string()).collect();
            retarget(path, Path::new(file), &aliases, &beside)
        };
        // Wally, the module is `src`: the links sit beside `src`
        assert_eq!(
            at("src/init.luau", "./packages/roblox/Signal", &[]).as_deref(),
            Some("./Signal")
        );
        assert_eq!(
            at("src/util.luau", "../packages/roblox/Signal", &[]).as_deref(),
            Some("../Signal")
        );
        assert_eq!(
            at("src/deep/util.luau", "../../packages/shared/Signal", &[]).as_deref(),
            Some("../../Signal")
        );
        // Wally, the module is the package itself
        assert_eq!(
            at("init.luau", "@self/packages/roblox/Signal", &[".."]).as_deref(),
            Some("./Signal")
        );
        assert_eq!(
            at("util.luau", "./packages/roblox/Signal", &[".."]).as_deref(),
            Some("../Signal")
        );
        // pesde: the links sit beside the package folder
        assert_eq!(
            at("src/init.luau", "./packages/luau/Signal", &[".."]).as_deref(),
            Some("../Signal")
        );
        assert_eq!(
            at("src/util.luau", "../packages/luau/Signal", &[".."]).as_deref(),
            Some("../../Signal")
        );
        // not a dependency, not a nested link, not relative
        assert_eq!(at("src/init.luau", "./packages/roblox/Other", &[]), None);
        assert_eq!(at("src/init.luau", "./Signal", &[]), None);
        assert_eq!(at("src/init.luau", "./vendor/roblox/Signal", &[]), None);
        assert_eq!(
            at("src/init.luau", "@pkg/packages/roblox/Signal", &[]),
            None
        );
    }

    #[test]
    fn a_wally_archive_holds_a_manifest_a_project_file_and_moved_requires() {
        let (root, manifest) = package(
            "wally",
            "src/init.luau",
            &[
                (
                    "src/init.luau",
                    "local Signal = require(\"./packages/roblox/Signal\")\n-- require(\"./packages/roblox/Signal\")\nreturn Signal\n",
                ),
                ("README.md", "# my-lib\n"),
            ],
        );
        let registry = registry(Kind::Wally, "acme/my-lib");
        let files =
            zip_files(wally_archive(&root, &manifest, &registry, "shared", &signal()).unwrap());

        let wally: toml::Table = toml::from_str(&files["wally.toml"]).unwrap();
        assert_eq!(wally["package"]["name"].as_str(), Some("acme/my-lib"));
        assert_eq!(wally["package"]["version"].as_str(), Some("1.2.3"));
        assert_eq!(wally["package"]["realm"].as_str(), Some("shared"));
        assert_eq!(
            wally["package"]["registry"].as_str(),
            Some(registry.index.as_str())
        );
        assert_eq!(wally["package"]["license"].as_str(), Some("MIT"));
        assert_eq!(
            wally["dependencies"]["Signal"].as_str(),
            Some("acme/signal@^2.0.0")
        );
        let project: serde_json::Value =
            serde_json::from_str(&files["default.project.json"]).unwrap();
        assert_eq!(project["name"], "my-lib");
        assert_eq!(project["tree"]["$path"], "src");
        // the require moves, and the comment stays
        assert_eq!(
            files["src/init.luau"],
            "local Signal = require(\"./Signal\")\n-- require(\"./packages/roblox/Signal\")\nreturn Signal\n"
        );
        assert!(files.contains_key("ember.toml") && files.contains_key("README.md"));
    }

    #[test]
    fn a_wally_archive_keeps_the_project_file_of_the_package() {
        let (root, manifest) = package(
            "wally-project",
            "lib/init.luau",
            &[
                (
                    "lib/init.luau",
                    "return require(\"./packages/roblox/Signal\")\n",
                ),
                (
                    "default.project.json",
                    "{ \"name\": \"Whatever\", \"tree\": { \"$path\": \"lib\" } }",
                ),
            ],
        );
        let registry = registry(Kind::Wally, "acme/my-lib");
        let mut server = signal();
        server[0].environment = Some(Environment::Server);
        let files =
            zip_files(wally_archive(&root, &manifest, &registry, "server", &server).unwrap());
        let project: serde_json::Value =
            serde_json::from_str(&files["default.project.json"]).unwrap();
        assert_eq!(project["name"], "my-lib");
        assert_eq!(files["lib/init.luau"], "return require(\"./Signal\")\n");
        // a server package goes into the other table
        let wally: toml::Table = toml::from_str(&files["wally.toml"]).unwrap();
        assert!(wally.get("dependencies").is_none());
        assert_eq!(
            wally["server-dependencies"]["Signal"].as_str(),
            Some("acme/signal@^2.0.0")
        );
    }

    #[test]
    fn a_wally_archive_needs_no_project_file_for_an_entry_at_the_root() {
        let (root, manifest) = package(
            "wally-root",
            "init.luau",
            &[(
                "init.luau",
                "return require(\"@self/packages/roblox/Signal\")\n",
            )],
        );
        let registry = registry(Kind::Wally, "acme/my-lib");
        let files =
            zip_files(wally_archive(&root, &manifest, &registry, "shared", &signal()).unwrap());
        assert!(!files.contains_key("default.project.json"));
        assert_eq!(files["init.luau"], "return require(\"./Signal\")\n");
    }

    #[test]
    fn a_pesde_archive_holds_a_manifest_and_moved_requires() {
        let (root, manifest) = package(
            "pesde",
            "src",
            &[
                (
                    "src/init.luau",
                    "return require(\"./packages/roblox/Signal\")\n",
                ),
                (
                    "src/util.luau",
                    "return require(\"../packages/roblox/Signal\")\n",
                ),
                ("default.project.json", "{}"),
                ("rokit.toml", "[tools]\n"),
            ],
        );
        let registry = registry(Kind::Pesde, "acme/my_lib");
        let mut dependencies = signal();
        dependencies.push(Mapped {
            alias: "Promise".to_string(),
            peer: true,
            name: "evaera/promise".to_string(),
            req: "*".to_string(),
            wally_index: Some("https://github.com/UpliftGames/wally-index".to_string()),
            environment: Some(Environment::Roblox),
        });
        let files =
            tar_files(pesde_archive(&root, &manifest, &registry, "roblox", &dependencies).unwrap());

        let pesde: toml::Table = toml::from_str(&files["pesde.toml"]).unwrap();
        assert_eq!(pesde["name"].as_str(), Some("acme/my_lib"));
        assert_eq!(pesde["version"].as_str(), Some("1.2.3"));
        assert_eq!(pesde["target"]["environment"].as_str(), Some("roblox"));
        // `main` names the folder, and pesde needs the file
        assert_eq!(pesde["target"]["lib"].as_str(), Some("src/init.luau"));
        assert_eq!(
            pesde["target"]["build_files"].as_array().unwrap(),
            &[toml::Value::from("src")]
        );
        let signal = &pesde["dependencies"]["Signal"];
        assert_eq!(signal["name"].as_str(), Some("acme/signal"));
        assert_eq!(signal["version"].as_str(), Some("^2.0.0"));
        assert_eq!(signal["index"].as_str(), Some(registry.index.as_str()));
        assert_eq!(signal["target"].as_str(), Some("roblox"));
        let promise = &pesde["peer_dependencies"]["Promise"];
        assert_eq!(promise["wally"].as_str(), Some("evaera/promise"));
        assert_eq!(
            promise["index"].as_str(),
            Some("https://github.com/UpliftGames/wally-index")
        );
        assert!(promise.get("target").is_none());

        assert_eq!(files["src/init.luau"], "return require(\"../Signal\")\n");
        assert_eq!(files["src/util.luau"], "return require(\"../../Signal\")\n");
        // pesde refuses these files
        assert!(!files.contains_key("default.project.json"));
        assert!(!files.contains_key("rokit.toml"));
        assert!(files.contains_key("ember.toml"));
    }

    #[test]
    fn a_private_package_has_no_mirror() {
        let manifest = Manifest::parse(
            "[package]\nname = \"acme/lib\"\nversion = \"1.0.0\"\nvisibility = \"private\"\n\n\
             [target]\nenvironment = \"roblox\"\n\n[mirrors]\nwally = true\n",
        )
        .unwrap();
        let error = registries(&manifest).unwrap_err().to_string();
        assert!(error.contains("not public"), "{error}");

        // a mirror that is off asks for nothing
        let off = Manifest::parse(
            "[package]\nname = \"acme/lib\"\nversion = \"1.0.0\"\nvisibility = \"private\"\n\n\
             [target]\nenvironment = \"roblox\"\n\n[mirrors]\nwally = false\n",
        )
        .unwrap();
        assert!(registries(&off).unwrap().is_empty());

        // Forest takes its copy from Wally
        let forest = Manifest::parse(
            "[package]\nname = \"acme/lib\"\nversion = \"1.0.0\"\n\n\
             [target]\nenvironment = \"roblox\"\n\n[mirrors]\nforest = true\n",
        )
        .unwrap();
        let error = registries(&forest).unwrap_err().to_string();
        assert!(error.contains("wally = true"), "{error}");
    }

    #[test]
    fn mirrors_takes_only_the_keys_that_embr_knows() {
        let error =
            Manifest::parse("[target]\nenvironment = \"roblox\"\n\n[mirrors]\nnpm = true\n")
                .unwrap_err()
                .to_string();
        assert!(error.contains("'npm'"), "{error}");
    }
}
