pub mod edit;
pub mod features;
pub mod highlight;
mod inherit;

use crate::error::Error;
use crate::net::registry;
use crate::registry::local;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

pub const MANIFEST_FILE: &str = "ember.toml";

/** the manifest's name before the ember rename. read with a warning until
embr 2.0, never written. */
pub const LEGACY_MANIFEST_FILE: &str = "lpm.toml";

/** The manifest to read inside `dir`.

Prefers ember.toml, falls back to lpm.toml, so a project written before the
rename keeps resolving without being touched. When neither is there it returns
the ember.toml path, so the caller reports the current name as missing rather
than the old one. */
pub fn manifest_in(dir: &Path) -> std::path::PathBuf {
    let current = dir.join(MANIFEST_FILE);
    if current.exists() {
        return current;
    }
    let legacy = dir.join(LEGACY_MANIFEST_FILE);
    if legacy.exists() { legacy } else { current }
}

/// Whether `file` is a manifest under either name.
pub fn is_manifest(file: &Path) -> bool {
    matches!(
        file.to_str(),
        Some(name) if name == MANIFEST_FILE || name == LEGACY_MANIFEST_FILE
    )
}

/// [indices] key used for dependencies that name no index.
pub const DEFAULT_INDEX_NAME: &str = "default";

/** the name of ember's own index, for `--index` and a dependency's `index`
key. it needs no [indices] entry, the same as `local`. it names ember even
when a `default` key or `embr self default-index` points somewhere else. */
pub const EMBER_INDEX_NAME: &str = "ember";

/** ember's own package index, the fallback for dependencies naming no index when
the project defines no `default` one. pesde-format entries whose `download` URLs
point at the registry CDN. written only by the ember API at publish time, read by
the CLI like any other git index. */
pub const DEFAULT_INDEX_URL: &str = "https://github.com/ember-luau/index";

#[derive(Serialize, Deserialize, Debug)]
pub struct Manifest {
    /** who this package is, for the registry. optional: a manifest that only
    consumes packages -- a game, an app, anything that never publishes -- has
    nothing to put here. `embr publish` is the one command that demands it, see
    [`Error::PackageMissing`]. */
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<Package>,
    /** what the package ships, `[target]` for one target or `[[target]]`
    for several. the first is the project's own: install, the fit warnings,
    init, workspaces, and `embr add` read only that one. read it through
    [`Manifest::target`] and [`Manifest::targets`]. */
    #[serde(
        rename = "target",
        default,
        skip_serializing_if = "Vec::is_empty",
        serialize_with = "serialize_targets",
        deserialize_with = "deserialize_targets"
    )]
    pub(crate) targets: Vec<Target>,
    #[serde(default, skip_serializing_if = "Config::is_default")]
    pub config: Config,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub indices: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dependencies: BTreeMap<String, Dependency>,
    /** packages that only this project's tests and tools use. install takes
    them for the root project alone, never for a dependency, and in any
    language. a published package keeps the table, but nothing reads it. */
    #[serde(
        rename = "dev-dependencies",
        default,
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub dev_dependencies: BTreeMap<String, Dependency>,
    /** packages that a project which installs this package must provide
    itself, so that there is one shared copy. install never installs a
    peer. it links the peer to the copy that the project has, and warns
    when there is none or its version does not match. in the project that
    installs, the table is only documentation: install does not read it. */
    #[serde(
        rename = "peer-dependencies",
        default,
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub peer_dependencies: BTreeMap<String, Dependency>,
    /** this package's opt-in features, see [`features`]. a dependency that
    a feature lists by its alias installs only when that feature is on. */
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub features: features::Features,
    /** the files and the entry module of each file feature, see
    [`features::FileFeature`]. additive: an older embr ignores the table,
    installs every file, and links the main entry alone. */
    #[serde(
        rename = "feature-files",
        default,
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub feature_files: features::FileFeatures,
    /** syntax rules for the code blocks on the package's page on the Ember
    site, see [`highlight`]. kept as TOML so that a key from a later embr
    still reads; `embr publish` checks it. additive: an older embr ignores
    the table, and drops it when it publishes. */
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight: Option<toml::Value>,
    /// replacements for dependencies of dependencies. see [`Override`].
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub overrides: BTreeMap<String, Override>,
    /** diffs applied to dependencies at install, "scope/name@version" ->
    a repo-relative .patch file, written by `embr patch commit`. root
    manifest only, same as [overrides]. a dependency's own table is never
    consulted, and publish strips it. keys parse with [`patch_key`],
    values validate with [`patch_path`]. */
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub patches: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tools: BTreeMap<String, Tool>,
    /// shell commands runnable with `embr run <name>`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub scripts: BTreeMap<String, Script>,
    /// what `embr studio open` opens in Roblox Studio.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub studio: Option<Studio>,
    /** the other registries that `embr publish` sends each version to, see
    [`Mirror`] and [`crate::registry::mirror`]. the key is `wally`, `pesde`
    or `forest`. the table ships, so the registry can show where else the
    package is. additive: an older embr ignores it. */
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mirrors: BTreeMap<String, Mirror>,
}

/** A `[mirrors]` entry: `wally = true`, or a table when the package has
another name there or goes to another index of that kind.

```toml
[mirrors]
wally = true
pesde = { name = "acme/my_lib" }
```
*/
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(untagged)]
pub enum Mirror {
    On(bool),
    Table {
        /** the package's name on the mirror. without it embr writes the
        Ember name in the mirror's spelling: `-` for Wally, `_` for pesde. */
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// the URL of the mirror's index, for a registry that is not the public one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<String>,
        /** the keys that an entry does not take. [`Manifest::validate`]
        refuses them: a misspelled `name` otherwise publishes the package
        under the default name, and no mirror takes a version back. */
        #[serde(flatten)]
        unknown: BTreeMap<String, toml::Value>,
    },
}

impl Mirror {
    pub fn is_on(&self) -> bool {
        !matches!(self, Mirror::On(false))
    }

    /// what [`Manifest::validate`] refuses in the entry under `key`.
    fn check(&self, key: &str) -> Result<(), Error> {
        let Mirror::Table { unknown, .. } = self else {
            return Ok(());
        };
        if key == "forest" {
            return Err(Error::ManifestInvalid(
                "[mirrors] forest takes true or false: Forest copies the Wally release under its Wally name".to_string(),
            ));
        }
        match unknown.keys().next() {
            Some(unknown) => Err(Error::ManifestInvalid(format!(
                "[mirrors] {key} has the key '{unknown}', which an entry does not take; it takes name and index"
            ))),
            None => Ok(()),
        }
    }

    pub fn name(&self) -> Option<&str> {
        match self {
            Mirror::Table { name, .. } => name.as_deref(),
            Mirror::On(_) => None,
        }
    }

    pub fn index(&self) -> Option<&str> {
        match self {
            Mirror::Table { index, .. } => index.as_deref(),
            Mirror::On(_) => None,
        }
    }
}

/** A `[scripts]` entry: one shell command, or several to run at once.

```toml
[scripts]
build = "rojo build -o game.rbxl"
serve = ["larvae process -w", "rojo serve .larvae/build.project.json"]
```

The array form is what the `concurrently` npm package exists to provide, and
it earns its place here for the same reason: a dev loop is usually two or
three long-running processes that have to come up together, and expressing
that as `a & b & wait` is neither portable to Windows nor able to tag whose
output is whose.

The two forms are not the same execution model, which is the thing to know
about them. One command inherits embr's stdio outright, so a TTY stays a TTY
and interactive programs work. Several have their output read through pipes
so each line can be tagged, which costs them that. See `sys::process`. */
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(untagged)]
pub enum Script {
    /// one shell command.
    Single(String),
    /// several shell commands, all started at once.
    Parallel(Vec<String>),
}

impl Script {
    /// the command lines this entry runs, in order. one for [`Script::Single`].
    pub fn commands(&self) -> &[String] {
        match self {
            Script::Single(command) => std::slice::from_ref(command),
            Script::Parallel(commands) => commands,
        }
    }
}

/// per-environment install locations, each defaults to "packages/<env>".
#[derive(Serialize, Deserialize, Debug, Default)]
pub struct Config {
    /// `shared-packages-out` is the pre-rename spelling, see [`Environment::Roblox`].
    #[serde(
        rename = "roblox-packages-out",
        alias = "shared-packages-out",
        skip_serializing_if = "Option::is_none"
    )]
    pub roblox_packages_out: Option<String>,
    #[serde(
        rename = "server-packages-out",
        skip_serializing_if = "Option::is_none"
    )]
    pub server_packages_out: Option<String>,
    #[serde(rename = "lune-packages-out", skip_serializing_if = "Option::is_none")]
    pub lune_packages_out: Option<String>,
    #[serde(rename = "luau-packages-out", skip_serializing_if = "Option::is_none")]
    pub luau_packages_out: Option<String>,
    #[serde(rename = "lute-packages-out", skip_serializing_if = "Option::is_none")]
    pub lute_packages_out: Option<String>,
    #[serde(rename = "seal-packages-out", skip_serializing_if = "Option::is_none")]
    pub seal_packages_out: Option<String>,
    #[serde(rename = "zune-packages-out", skip_serializing_if = "Option::is_none")]
    pub zune_packages_out: Option<String>,
    /// how the requires embr writes look, see [`RequireStyle`].
    #[serde(default, skip_serializing_if = "RequireStyle::is_string")]
    pub requires: RequireStyle,
    /** whether install writes a require alias for each packages folder to
    `.luaurc` or `.config.luau`. None means yes. */
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aliases: Option<bool>,
    /** whether install keeps `luau-lsp.types.definitionFiles` in
    `.vscode/settings.json` in step with the packages. None means yes. */
    #[serde(rename = "definition-files", skip_serializing_if = "Option::is_none")]
    pub definition_files: Option<bool>,
}

/** how embr writes the requires it generates: link files, and package
requires it points at their new place (#43). */
#[derive(Serialize, Deserialize, Debug, Default, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RequireStyle {
    /** `require("./packages/roblox/x")`, which every runtime reads. embr
    also turns a package's own `script.Parent.X` requires into strings. */
    #[default]
    String,
    /** `require(script.Parent.packages.roblox.x)`, Roblox's dot requires.
    a package's own instance requires stay as it wrote them. */
    Instance,
}

impl RequireStyle {
    fn is_string(&self) -> bool {
        *self == RequireStyle::String
    }
}

impl Config {
    fn is_default(&self) -> bool {
        self.roblox_packages_out.is_none()
            && self.server_packages_out.is_none()
            && self.lune_packages_out.is_none()
            && self.luau_packages_out.is_none()
            && self.lute_packages_out.is_none()
            && self.seal_packages_out.is_none()
            && self.zune_packages_out.is_none()
            && self.requires.is_string()
            && self.aliases.is_none()
            && self.definition_files.is_none()
    }
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Package {
    pub name: String,
    pub version: String,
    /** never published. workspace roots that only exist to hold members set this
    so publish skips them. chief's root manifest is the archetype. */
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    /// a link for the registry's package page, such as the package's own docs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /** a picture of the package, a .png, .jpg, .webp, or .gif file inside it.
    the registry shows it in place of the box icon. it always ships. */
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    /** who sees the package on the registry. absent means public. the name
    is not `private`, which already means "never publish". */
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visibility: Option<Visibility>,
}

/** `[package] visibility`. the registry reads it from the archive's
ember.toml at publish. an enum, so a typo fails here and does not publish
the package as public, which cannot be undone. */
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    Public,
    /// anyone with the link sees it.
    Unlisted,
    /// only people with access see it.
    Private,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Target {
    pub environment: Environment,
    /** entry point, e.g. "src/init.luau". not needed when `workspace` is set,
    a workspace root has no code of its own to require. */
    #[serde(skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    /// member globs relative to this manifest, like `workspace = ["packages/*"]`.
    /// `!` negates, literal "." includes the root. having members makes this
    /// a workspace root, publish/install there run for every member. pesde's
    /// spelling `workspace_members` is accepted as an alias. read through
    /// [`Manifest::workspace_members`].
    #[serde(
        rename = "workspace",
        alias = "workspace_members",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub workspace: Vec<String>,
    /// what goes into the published archive, plain file/dir paths or globs
    /// like `src/*`. a dir covers everything under it. empty means everything
    /// sensible, the default walk minus VCS/output dirs.
    #[serde(default, alias = "include", skip_serializing_if = "Vec::is_empty")]
    pub includes: Vec<String>,
    /** subtracted from whatever `includes` or the default walk selected, same
    path-or-glob entries. ember.toml always ships. */
    #[serde(default, alias = "exclude", skip_serializing_if = "Vec::is_empty")]
    pub excludes: Vec<String>,
    /** what the shipped files are written in. independent of `environment`:
    an Alloy package for Lune is `lune` plus `alloy`. */
    #[serde(default, skip_serializing_if = "Language::is_luau")]
    pub language: Language,
    /** the `.d.luau` files this package gives luau-lsp, as paths, folders,
    or globs. empty means every `.d.luau` in the package, at most ten. */
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub definitions: Vec<String>,
    /** the versions of its runtime and its language that this target needs,
    such as `{ lune = ">=0.9.0", alloy = "^0.4.0" }`. install only warns on a
    mismatch, see [`Target::requires_keys`] for the keys. */
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub requires: BTreeMap<String, String>,
}

impl Target {
    /** the name that the index keys this target by. it is the environment
    alone for Luau, else `<environment>-<language>`, such as `roblox-alloy`. */
    pub fn id(&self) -> String {
        match self.language {
            Language::Luau => self.environment.to_string(),
            language => format!("{}-{language}", self.environment),
        }
    }

    /** the keys `requires` takes: the runtime, when it has a version to ask
    for, and the language. each key is also the program that gives the
    version. */
    pub fn requires_keys(&self) -> Vec<&'static str> {
        let mut keys: Vec<&str> = self.environment.runtime().into_iter().collect();
        // portable Luau in Luau names `luau` twice
        if !keys.contains(&self.language.as_str()) {
            keys.push(self.language.as_str());
        }
        keys
    }

    /// refuses a `requires` key that [`Target::requires_keys`] does not give, and a value that is no requirement.
    fn check_requires(&self) -> Result<(), Error> {
        let keys = self.requires_keys();
        for (key, requirement) in &self.requires {
            if !keys.contains(&key.as_str()) {
                return Err(Error::ManifestInvalid(format!(
                    "the requires of target '{}' has the key '{key}'; the allowed keys are {}",
                    self.id(),
                    keys.join(", ")
                )));
            }
            parse_version_req(requirement).map_err(|error| {
                Error::ManifestInvalid(format!(
                    "the requires of target '{}' gives {key} '{requirement}', which is not a version requirement: {error}",
                    self.id()
                ))
            })?;
        }
        Ok(())
    }
}

/// writes one target as a `[target]` table and several as `[[target]]`.
fn serialize_targets<S: serde::Serializer>(
    targets: &[Target],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match targets {
        [target] => target.serialize(serializer),
        targets => targets.serialize(serializer),
    }
}

/** reads `[target]` or `[[target]]` into one list, and refuses two targets
with the same ID: the index has one entry for each ID. */
fn deserialize_targets<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<Target>, D::Error> {
    use serde::de::Error as _;
    let targets = match toml::Value::deserialize(deserializer)? {
        toml::Value::Array(items) => items
            .into_iter()
            .map(Target::deserialize)
            .collect::<Result<Vec<_>, _>>(),
        table => Target::deserialize(table).map(|target| vec![target]),
    }
    .map_err(D::Error::custom)?;
    let mut ids = std::collections::HashSet::new();
    for target in &targets {
        let id = target.id();
        if !ids.insert(id.clone()) {
            return Err(D::Error::custom(format!(
                "two targets have the ID '{id}'; give each one a different environment or language"
            )));
        }
    }
    Ok(targets)
}

/** the language of a package's own files. Alloy and Loom build to plain
Luau, so their packages install wherever a Luau one does. Luwu needs a
Luwu host, such as Seal, so its packages need a Luwu project. */
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    Luau,
    /// a strict superset of Luau, built by `alloy build`
    Alloy,
    /// a Roblox DSL, built by `loom build`
    Loom,
    Luwu,
}

impl Language {
    pub fn is_luau(&self) -> bool {
        *self == Language::Luau
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Language::Luau => "luau",
            Language::Alloy => "alloy",
            Language::Loom => "loom",
            Language::Luwu => "luwu",
        }
    }

    /// the language that `as_str` spells `name`. None for a name embr does not know.
    pub fn parse(name: &str) -> Option<Language> {
        [
            Language::Luau,
            Language::Alloy,
            Language::Loom,
            Language::Luwu,
        ]
        .into_iter()
        .find(|language| language.as_str() == name)
    }

    /** the compiler whose `build` writes this language's Luau before a
    publish. None for languages that ship their sources as they are. */
    pub fn builder(self) -> Option<&'static str> {
        match self {
            Language::Alloy => Some("alloy"),
            Language::Loom => Some("loom"),
            Language::Luau | Language::Luwu => None,
        }
    }

    /** whether a project in `self` takes a package in `package`: its own
    language, or plain Luau, the base every language reads. languages do
    not reach into each other, so a Luau project takes no Alloy package. */
    pub fn accepts(self, package: Language) -> bool {
        package == self || package == Language::Luau
    }

    /// the name people write: "Luau", "Alloy", "Loom", "Luwu".
    pub fn title(self) -> &'static str {
        match self {
            Language::Luau => "Luau",
            Language::Alloy => "Alloy",
            Language::Loom => "Loom",
            Language::Luwu => "Luwu",
        }
    }
}

impl fmt::Display for Language {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// where a package's Luau code runs. output folders under packages/ use the serialized lowercase form.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Environment {
    /** Luau code that must run in Roblox, on either side.
    spelled `shared` before this rename, after wally's realm. that name read
    as "shared between packages" often enough to be worth losing, so `roblox`
    is what everything writes now -- but `shared` still parses everywhere,
    since every already-published manifest and lockfile says it. */
    #[serde(alias = "shared")]
    Roblox,
    /** Roblox server-side only. it takes pesde's name, `roblox_server`, and
    reads `server`, the name before, everywhere. its packages folder keeps the
    name `server`, see [`Environment::dir_name`]. */
    #[serde(rename = "roblox_server", alias = "server")]
    Server,
    /// needs the Lune runtime
    Lune,
    /** portable code: it runs on any runtime of its language. a manifest
    writes `portable`; `luau`, the name before, still parses. lockfiles,
    target IDs and the packages folder keep `luau`, so older embr reads
    them. */
    #[serde(alias = "portable")]
    Luau,
    /// needs the Lute runtime
    Lute,
    /// needs the Seal runtime, which runs Luau and Luwu
    Seal,
    /// needs the Zune runtime
    Zune,
}

impl Environment {
    pub const ALL: [Environment; 7] = [
        Environment::Roblox,
        Environment::Server,
        Environment::Lune,
        Environment::Luau,
        Environment::Lute,
        Environment::Seal,
        Environment::Zune,
    ];

    /** the folder under packages/ that this environment's packages install
    to. it differs from [`Environment::as_str`] only for `roblox_server`,
    whose folder stays `server` so existing Rojo project paths keep working.
    a project reads its own folder names from [`Manifest::packages_dir`]. */
    pub fn dir_name(self) -> &'static str {
        match self {
            Environment::Roblox => "roblox",
            Environment::Server => "server",
            Environment::Lune => "lune",
            Environment::Luau => "luau",
            Environment::Lute => "lute",
            Environment::Seal => "seal",
            Environment::Zune => "zune",
        }
    }

    /** the name that a new manifest writes: `portable` for the portable
    environment, else [`Environment::as_str`]. */
    pub fn manifest_name(self) -> &'static str {
        match self {
            Environment::Luau => "portable",
            other => other.as_str(),
        }
    }

    /// the name that embr writes and prints, such as `roblox_server`.
    pub fn as_str(self) -> &'static str {
        match self {
            Environment::Server => "roblox_server",
            other => other.dir_name(),
        }
    }

    /** the program that runs this environment, which a `requires` key
    names. None for Roblox: no package can ask for a version of it. */
    pub fn runtime(self) -> Option<&'static str> {
        match self {
            Environment::Roblox | Environment::Server => None,
            other => Some(other.as_str()),
        }
    }

    /// translates a pesde `target.environment` value.
    pub fn from_pesde(environment: &str) -> Result<Self, Error> {
        match environment {
            "roblox" => Ok(Environment::Roblox),
            "roblox_server" => Ok(Environment::Server),
            "lune" => Ok(Environment::Lune),
            "luau" => Ok(Environment::Luau),
            "lute" => Ok(Environment::Lute),
            other => Err(Error::UnsupportedEnvironment(other.to_string())),
        }
    }

    /// translates a wally `realm` value.
    pub fn from_wally_realm(realm: &str) -> Result<Self, Error> {
        match realm {
            "shared" => Ok(Environment::Roblox),
            "server" => Ok(Environment::Server),
            other => Err(Error::UnsupportedEnvironment(other.to_string())),
        }
    }

    /** parses embr's own environment names like "roblox" and "lune". `shared`
    is the pre-rename spelling of `roblox`, and `server` of `roblox_server`. */
    pub fn from_embr(environment: &str) -> Result<Self, Error> {
        match environment {
            "roblox" | "shared" => Ok(Environment::Roblox),
            "roblox_server" | "server" => Ok(Environment::Server),
            "lune" => Ok(Environment::Lune),
            "luau" | "portable" => Ok(Environment::Luau),
            "lute" => Ok(Environment::Lute),
            "seal" => Ok(Environment::Seal),
            "zune" => Ok(Environment::Zune),
            other => Err(Error::UnsupportedEnvironment(other.to_string())),
        }
    }

    /** whether a project in `self` can use a package published for
    `package`. portable Luau runs anywhere, a Roblox server runs shared
    Roblox code (wally's realm rule), and Lune runs Roblox code through
    its `@lune/roblox` DOM. */
    pub fn accepts(self, package: Environment) -> bool {
        self == package
            || package == Environment::Luau
            || (matches!(self, Environment::Server | Environment::Lune)
                && package == Environment::Roblox)
    }
}

impl fmt::Display for Environment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// the [studio] table, either a published place with both IDs or a local place file.
#[derive(Serialize, Deserialize, Debug, Default)]
pub struct Studio {
    /// universe (experience) ID the place belongs to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub universe: Option<u64>,
    /// place ID inside the universe.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<u64>,
    /// path to a .rbxl/.rbxlx place file, relative to ember.toml.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /** the tool that syncs the project with Studio. unset, embr reads the
    disk, see [`crate::project::azul::sync_tool`]. */
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync: Option<SyncTool>,
    /// the folder Azul mirrors Studio into, Azul's `syncDir`. "sync" when unset.
    #[serde(rename = "sync-dir", skip_serializing_if = "Option::is_none")]
    pub sync_dir: Option<String>,
    /// the Studio folder the roblox packages go to, "ReplicatedStorage.Packages" when unset.
    #[serde(rename = "roblox-packages", skip_serializing_if = "Option::is_none")]
    pub roblox_packages: Option<String>,
    /// the Studio folder the server packages go to, "ServerStorage.Packages" when unset.
    #[serde(rename = "server-packages", skip_serializing_if = "Option::is_none")]
    pub server_packages: Option<String>,
    /** anything else written under [studio]. the table gets hand-edited a lot and
    a typo'd key would otherwise read as "unconfigured", so `target()` reports
    these. only there, though. `deny_unknown_fields` would let a [studio] typo
    fail unrelated commands. */
    #[serde(flatten)]
    pub unknown: BTreeMap<String, toml::Value>,
}

/// the tool that syncs a project with Roblox Studio, `sync` under [studio].
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SyncTool {
    /// the files are the source and `rojo serve` sends them to Studio.
    Rojo,
    /// Studio is the source and Azul mirrors it to disk. embr pushes the packages.
    Azul,
}

/// a validated [studio] table, the one thing `embr studio open` should open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StudioTarget {
    /// published place, opened through the roblox-studio: protocol.
    Place { universe: u64, place: u64 },
    /// local place file, opened through the OS file association.
    File(String),
}

impl Studio {
    /// reduces the table to what to open. everything that can be wrong with a hand-written [studio] gets caught here, before any launch attempt.
    pub fn target(&self) -> Result<StudioTarget, Error> {
        if let Some((key, _)) = self.unknown.first_key_value() {
            return Err(Error::StudioUnknownKey(key.clone()));
        }
        if self.file.is_some() && (self.universe.is_some() || self.place.is_some()) {
            return Err(Error::StudioConflict);
        }

        match (self.file.as_deref(), self.universe, self.place) {
            (Some(file), ..) => {
                let file = file.trim();
                if file.is_empty() {
                    return Err(Error::StudioEmptyFile);
                }
                Ok(StudioTarget::File(file.to_string()))
            }
            (None, Some(universe), Some(place)) => {
                for (key, id) in [("universe", universe), ("place", place)] {
                    if id == 0 {
                        return Err(Error::StudioInvalidId(key));
                    }
                }
                Ok(StudioTarget::Place { universe, place })
            }
            (None, Some(_), None) => Err(Error::StudioIncomplete {
                has: "universe",
                needs: "place",
            }),
            (None, None, Some(_)) => Err(Error::StudioIncomplete {
                has: "place",
                needs: "universe",
            }),
            (None, None, None) => Err(Error::StudioUnconfigured),
        }
    }
}

/* untagged, so serde tries the shapes in order. `Git` and `Path` come
first: `{ path = "../lib", name = "acme/lib", version = "^1" }` also has
the keys of `Registry`. each shape keeps the keys that it does not take in
`unknown`, and [`Manifest::validate`] refuses them. without that, the
untagged match ignores a key, such as `features` on a path entry, and
gives no error */
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(untagged)]
pub enum Dependency {
    /** a git repository: `{ git = "https://github.com/acme/lib", tag =
    "v1.2.0" }`. at most one of `rev`, `tag` and `branch`, and none means
    the default branch. ember.lock keeps the commit, so a branch stays
    where it was until `embr install --refresh`. the registry part works
    as on [`Dependency::Path`]. */
    Git {
        /// an https or ssh URL, see [`crate::registry::index::git::check_url`].
        git: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rev: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<String>,
        /// see [`Dependency::target`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        /// see [`Dependency::entry`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        entry: Option<String>,
        /// see [`Dependency::features`].
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        features: Vec<String>,
        /// see [`Dependency::default_features`].
        #[serde(
            rename = "default-features",
            default = "yes",
            skip_serializing_if = "is_yes"
        )]
        default_features: bool,
        /// read only so that [`Manifest::validate`] can refuse `path` beside `git`.
        #[serde(default, skip_serializing)]
        path: Option<toml::Value>,
        /// the keys that this shape does not take, see [`Dependency::unknown_keys`].
        #[serde(flatten)]
        unknown: BTreeMap<String, toml::Value>,
    },
    /** a folder on this computer: `{ path = "../my-lib" }`. install links
    it in place, as it links a workspace member, so an edit there shows on
    the next install. `name`, `version` and `index` are the registry part:
    publish writes them in place of the path, as Cargo does. */
    Path {
        /// the folder, relative to the manifest that names it.
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<String>,
        /// see [`Dependency::target`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        /// see [`Dependency::entry`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        entry: Option<String>,
        /// see [`Dependency::features`].
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        features: Vec<String>,
        /// see [`Dependency::default_features`].
        #[serde(
            rename = "default-features",
            default = "yes",
            skip_serializing_if = "is_yes"
        )]
        default_features: bool,
        /// the keys that this shape does not take, see [`Dependency::unknown_keys`].
        #[serde(flatten)]
        unknown: BTreeMap<String, toml::Value>,
    },
    /// package from an index: `{ name = "scope/pkg", version = "^", index = "wally" }`.
    Registry {
        /// "scope/name" identifier.
        name: String,
        /** semver requirement. "^" alone means "latest". empty only beside
        `channel`, which then picks the version alone. */
        #[serde(default, skip_serializing_if = "String::is_empty")]
        version: String,
        /** a channel of the package, such as `beta`. the resolver takes the
        exact version that the channel names in the ember index, and
        `version`, when it is there, must take that version. ember.lock pins
        the version, so only `embr update` reads the channel again. */
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel: Option<String>,
        /// key into [indices]. None means the default embr index.
        #[serde(skip_serializing_if = "Option::is_none")]
        index: Option<String>,
        /// see [`Dependency::target`]. kept unparsed so a typo reports itself
        /// instead of failing the untagged match with "no variant".
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        /// see [`Dependency::entry`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        entry: Option<String>,
        /** an unlisted package's link key, 32 hex characters. embr sends it
        only to the registry API. anyone who reads ember.toml can use it. */
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        /** install tries it, and skips it with one line when it does not
        resolve or download. the package then has no link file for it. */
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        optional: bool,
        /// see [`Dependency::features`].
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        features: Vec<String>,
        /// see [`Dependency::default_features`].
        #[serde(
            rename = "default-features",
            default = "yes",
            skip_serializing_if = "is_yes"
        )]
        default_features: bool,
        /// the keys that this shape does not take, see [`Dependency::unknown_keys`].
        #[serde(flatten)]
        unknown: BTreeMap<String, toml::Value>,
    },
    /** another member of this workspace, pesde-style:
    `{ workspace = "scope/pkg", version = "^" }`. linked in place during
    development. `version` is a version TYPE like `^`, `~`, `=`, `*`, or a full
    requirement, applied to the member's current version only at publish time,
    see [`workspace_version_req`]. */
    Workspace {
        workspace: String,
        #[serde(default = "default_workspace_version")]
        version: String,
        /// see [`Dependency::target`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        /// see [`Dependency::entry`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        entry: Option<String>,
        /// see [`Dependency::features`].
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        features: Vec<String>,
        /// see [`Dependency::default_features`].
        #[serde(
            rename = "default-features",
            default = "yes",
            skip_serializing_if = "is_yes"
        )]
        default_features: bool,
        /// the keys that this shape does not take, see [`Dependency::unknown_keys`].
        #[serde(flatten)]
        unknown: BTreeMap<String, toml::Value>,
    },
}

fn default_workspace_version() -> String {
    "^".to_string()
}

fn yes() -> bool {
    true
}

fn is_yes(value: &bool) -> bool {
    *value
}

impl Dependency {
    /** the `target` an entry states, e.g.
    `Chief = { name = "chief/core", version = "^", target = "roblox_server" }`.

    it overrides which environment tree a *direct* dependency installs
    under, so a package published for Roblox can be pulled into the server
    root instead of the project's own, and it picks the target of a
    multi-target index entry to match. parsed by [`dependency_target`],
    which is also where the roblox/server restriction lives.

    direct only, and that is a rule about the tree, not a shortcut. every
    other entry reaches the resolver with a context already inherited from
    the root of its subtree, and moving one out of that tree would strand
    its dependents: they link what is installed alongside them and nothing
    else. so `target` on a specifier embr only ever meets transitively --
    an `[overrides]` value, or a workspace member's own dependency while
    the *root* installs -- has no effect. it is honored when that member
    installs itself, where the same entry is a direct dependency. */
    pub fn target(&self) -> Option<&str> {
        match self {
            Dependency::Registry { target, .. }
            | Dependency::Workspace { target, .. }
            | Dependency::Path { target, .. }
            | Dependency::Git { target, .. } => target.as_deref(),
        }
    }

    /** the `entry` an entry states, e.g.
    `Vow = { name = "synttx/vow", version = "^", entry = "src/vow" }`.

    which module inside the package its link file points at, for packages
    that name none themselves and ship nothing embr can guess from. it beats
    both what the package declares and the guess, so it is also the way out
    of a guess that picked the wrong file.

    keyed by package, not by alias, so it reaches the same package wherever
    it turns up: state it on a direct dependency and a dependent's nested
    link to that package uses it too. */
    pub fn entry(&self) -> Option<&str> {
        match self {
            Dependency::Registry { entry, .. }
            | Dependency::Workspace { entry, .. }
            | Dependency::Path { entry, .. }
            | Dependency::Git { entry, .. } => entry.as_deref(),
        }
    }

    /// whether the entry says `optional = true`. a workspace member is always there.
    pub fn optional(&self) -> bool {
        matches!(self, Dependency::Registry { optional: true, .. })
    }

    /** the features that this entry turns on in the package, e.g.
    `ui = { name = "acme/ui", version = "^1", features = ["icons"] }`. the
    enabled features of a package are the union over every dependent in one
    environment root, as in Cargo. a path folder or a git commit has its own
    [features] table, which this choice reads as a registry package's. */
    pub fn features(&self) -> &[String] {
        match self {
            Dependency::Registry { features, .. }
            | Dependency::Workspace { features, .. }
            | Dependency::Path { features, .. }
            | Dependency::Git { features, .. } => features,
        }
    }

    /// whether the package's `default` features are on. `default-features = false` turns them off.
    pub fn default_features(&self) -> bool {
        match self {
            Dependency::Registry {
                default_features, ..
            }
            | Dependency::Workspace {
                default_features, ..
            }
            | Dependency::Path {
                default_features, ..
            }
            | Dependency::Git {
                default_features, ..
            } => *default_features,
        }
    }

    /// the `channel` of a registry entry, see [`Dependency::Registry`].
    pub fn channel(&self) -> Option<&str> {
        match self {
            Dependency::Registry { channel, .. } => channel.as_deref(),
            _ => None,
        }
    }

    /// the keys of the entry that its shape does not take, such as a typo.
    pub fn unknown_keys(&self) -> impl Iterator<Item = &String> {
        match self {
            Dependency::Registry { unknown, .. }
            | Dependency::Workspace { unknown, .. }
            | Dependency::Path { unknown, .. }
            | Dependency::Git { unknown, .. } => unknown.keys(),
        }
    }

    /// what the docs call the shape: a registry, workspace, path or git entry.
    pub fn form(&self) -> &'static str {
        match self {
            Dependency::Registry { .. } => "registry",
            Dependency::Workspace { .. } => "workspace",
            Dependency::Path { .. } => "path",
            Dependency::Git { .. } => "git",
        }
    }

    /** the package this entry names, whichever shape it takes. a path or
    git entry without `name` names none here: the package's own manifest
    says it, and the resolver reads that. */
    pub fn package(&self) -> &str {
        match self {
            Dependency::Registry { name, .. } => name,
            Dependency::Workspace { workspace, .. } => workspace,
            Dependency::Path { name, .. } | Dependency::Git { name, .. } => {
                name.as_deref().unwrap_or_default()
            }
        }
    }
}

/** parses a dependency's `target` override, see [`Dependency::target`].
`alias` only names the entry in the error.

only the two Roblox trees can be chosen. the rest are runtimes -- moving a
Roblox package into `lune` would put it where nothing that runs it lives,
and embr would have no way to tell that from a typo. */
pub fn dependency_target(
    alias: &str,
    dependency: &Dependency,
) -> Result<Option<Environment>, Error> {
    let Some(target) = dependency.target() else {
        return Ok(None);
    };
    match Environment::from_embr(target.trim()) {
        Ok(environment) => Ok(Some(environment)),
        Err(_) => Err(Error::DependencyTargetInvalid {
            alias: alias.to_string(),
            target: target.to_string(),
        }),
    }
}

/** an [overrides] value, what an alias path should resolve to instead of
what the dependency's own manifest asked for. keys name an edge. in
`"Foo.Bar"`, `Foo` is an alias under this manifest's [dependencies] and
`Bar` is the alias Foo's own manifest declares. aliases are case-sensitive
and spelled exactly as each parent wrote them, package names are not what
paths are made of. values are either the alias of one of this manifest's
own [dependencies] entries, `"Foo.Bar" = "Bar"` meaning use mine, or a
full specifier.

semantics under embr's flat install model, plainly. an override redirects
that one edge. other dependents that ask for the original package by
name keep it, and both packages then coexist in the set, each linked
where it was asked for. only the root manifest's [overrides] is
consulted, a workspace member's own table applies when the member
itself installs, and a published package's is inert. a package's edges
are walked once, on its first discovery, root aliases seeding in
alphabetical order, so a three-segment path must spell that first
route. segments below an overridden edge address the *replacement's*
dependencies. */
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(untagged)]
pub enum Override {
    /// alias of an entry under this manifest's own [dependencies]
    Alias(String),
    /// a dependency specifier, same shapes as a [dependencies] value
    Specifier(Box<Dependency>),
}

/** expands an [overrides] key into alias paths, dot-separated chains from
a direct dependency down. one key can cover several paths separated by
commas, `"foo.bar, baz.bar" = ...`. a path needs at least two segments,
a single alias would name one of your own [dependencies], which you can
just edit. aliases that themselves contain dots or whitespace can't be
addressed. pick the specifier form under a different alias if that ever
bites. */
pub fn override_paths(key: &str) -> Result<Vec<Vec<String>>, Error> {
    key.split(',')
        .map(|path| {
            let segments: Vec<String> = path.trim().split('.').map(str::to_string).collect();
            let valid = segments.len() >= 2
                && segments
                    .iter()
                    .all(|segment| !segment.is_empty() && !segment.contains(char::is_whitespace));
            if !valid {
                return Err(Error::OverrideBadPath(key.to_string()));
            }
            Ok(segments)
        })
        .collect()
}

/** splits a `[patches]` key, "scope/name@1.2.3" -> (name, exact version).
split at the first '@', so build metadata like `acme/foo@1.0.0+build.5` simply
lives inside the version. exact because a patch is a claim about one
published archive. a range would make "which bytes" depend on resolution. */
pub fn patch_key(key: &str) -> Result<(String, semver::Version), Error> {
    let invalid = |reason: String| Error::PatchKeyInvalid {
        key: key.to_string(),
        reason,
    };
    let Some((name, version)) = key.split_once('@') else {
        return Err(invalid("expected 'scope/name@version'".to_string()));
    };
    if split_package_name(name).is_err() {
        return Err(invalid(format!(
            "'{name}' is not a 'scope/name' package name"
        )));
    }
    let version = semver::Version::parse(version)
        .map_err(|error| invalid(format!("'{version}' is not an exact version ({error})")))?;
    Ok((name.to_string(), version))
}

/** validates a `[patches]` value, a relative path that stays inside the
project. absolute paths and `..` escapes are refused. a patch is part of
the repo, or installs stop being reproducible for anyone else. */
pub fn patch_path(key: &str, path: &str) -> Result<std::path::PathBuf, Error> {
    use std::path::Component;

    let invalid = || Error::PatchPathInvalid {
        key: key.to_string(),
        path: path.to_string(),
    };
    let relative = Path::new(path);
    if path.is_empty() || relative.is_absolute() {
        return Err(invalid());
    }
    let mut depth: i64 = 0;
    for component in relative.components() {
        match component {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir => {
                depth -= 1;
                if depth < 0 {
                    return Err(invalid()); // climbed out of the project
                }
            }
            // windows drive prefixes and root markers are absolute in spirit
            Component::Prefix(_) | Component::RootDir => return Err(invalid()),
        }
    }
    Ok(relative.to_path_buf())
}

/** the registry requirement a workspace dependency publishes as, pesde's rules
exactly. `^`/`~`/`=` prefix the member's current version, `^` + `1.2.3` ->
`^1.2.3`. `*` stays "any". anything else must already be a full semver
requirement and passes through unchanged. */
pub fn workspace_version_req(
    version: &str,
    member_version: &semver::Version,
) -> Result<String, Error> {
    let version = version.trim();
    Ok(match version {
        "*" => "*".to_string(),
        "" | "^" => format!("^{member_version}"),
        "~" => format!("~{member_version}"),
        "=" => format!("={member_version}"),
        other => {
            semver::VersionReq::parse(other)?;
            other.to_string()
        }
    })
}

/// the prefix of a tool that npm publishes, as in `npm:azul-sync@2.4.0`.
pub const NPM_PREFIX: &str = "npm:";

/// the prefix of a tool on the Ember registry, as in `ember:acme/tool@1.0.0`.
pub const EMBER_PREFIX: &str = "ember:";

/** a pinned tool, written in ember.toml as the single string
"owner/repo@version" under [tools], the key being the alias. a tool that
npm publishes is "npm:package@version", a tool on Ember is
"ember:scope/name@version". a bare owner/repo stays GitHub, so old
manifests keep their meaning. */
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tool {
    /// "owner/repo" GitHub repository, "npm:" and the npm package name, or "ember:scope/name".
    pub repository: String,
    /// exact release version, no leading 'v'.
    pub version: String,
}

impl Tool {
    /// parses an "owner/repo@version", "ember:scope/name@version" or "npm:package@version" tool spec.
    pub fn parse(spec: &str) -> Result<Self, Error> {
        let invalid = || Error::InvalidToolSpec(spec.to_string());

        /* the name rules of a package keep the name safe as a storage
        folder, and Ember only takes semver versions */
        if let Some(name) = spec.trim().strip_prefix(EMBER_PREFIX) {
            return match name.split_once('@') {
                Some((name, version))
                    if split_package_name(name).is_ok()
                        && semver::Version::parse(version).is_ok() =>
                {
                    Ok(Tool {
                        repository: format!("{EMBER_PREFIX}{name}"),
                        version: version.to_string(),
                    })
                }
                _ => Err(invalid()),
            };
        }

        if let Some(package) = spec.trim().strip_prefix(NPM_PREFIX) {
            return match split_npm_spec(package) {
                Some((name, Some(version)))
                    if !version.contains('@') && crate::sys::paths::is_safe_version(version) =>
                {
                    Ok(Tool {
                        repository: format!("{NPM_PREFIX}{name}"),
                        version: version.to_string(),
                    })
                }
                _ => Err(invalid()),
            };
        }

        let (repository, version) = spec.trim().split_once('@').ok_or_else(invalid)?;
        // the version names a folder under ~/.ember/tools, see `is_safe_version`
        if version.contains('@') || !crate::sys::paths::is_safe_version(version) {
            return Err(invalid());
        }
        Self::split_repository(repository).map_err(|_| invalid())?;

        Ok(Tool {
            repository: repository.to_string(),
            version: version.to_string(),
        })
    }

    /** splits an "owner/repo" GitHub repository name. unlike index package names,
    see `split_package_name`, GitHub owners/repos may contain uppercase and dots
    like "JohnnyMorganz/StyLua", so mostly the shape is validated, exactly one '/',
    both halves non-empty. backslashes and dot-only components are rejected.
    GitHub never allows them, and either could steer the storage path out of
    ~/.ember/tools on windows. */
    pub fn split_repository(repository: &str) -> Result<(&str, &str), Error> {
        let valid =
            |half: &str| !half.is_empty() && half != "." && half != ".." && !half.contains('\\');
        match repository.split_once('/') {
            Some((owner, repo)) if valid(owner) && valid(repo) && !repo.contains('/') => {
                Ok((owner, repo))
            }
            _ => Err(Error::InvalidToolSpec(repository.to_string())),
        }
    }
}

impl Tool {
    /// the npm package of a tool that npm publishes, None for a GitHub tool.
    pub fn npm_package(&self) -> Option<&str> {
        self.repository.strip_prefix(NPM_PREFIX)
    }

    /// the "scope/name" of a tool on Ember, None for any other tool.
    pub fn ember_name(&self) -> Option<&str> {
        self.repository.strip_prefix(EMBER_PREFIX)
    }
}

/** splits "name@version" or "@scope/name@version" into the npm package name
and the version, None when the spec gives no version. None for the whole
spec when the name is not one npm accepts. the name check also keeps the
name safe as a storage folder: no `..`, no backslash, one `/` at most. */
pub fn split_npm_spec(spec: &str) -> Option<(&str, Option<&str>)> {
    let (name, version) = match spec.rfind('@') {
        Some(at) if at > 0 => (&spec[..at], Some(&spec[at + 1..])),
        _ => (spec, None),
    };
    let part = |part: &str| {
        !part.is_empty()
            && !part.starts_with(['.', '_'])
            && part
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-._~".contains(c))
    };
    let valid = match name.strip_prefix('@') {
        Some(scoped) => scoped
            .split_once('/')
            .is_some_and(|(scope, package)| part(scope) && part(package)),
        None => part(name),
    };
    valid.then_some((name, version))
}

impl fmt::Display for Tool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.repository, self.version)
    }
}

impl Serialize for Tool {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Tool {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let spec = String::deserialize(deserializer)?;
        Tool::parse(&spec).map_err(serde::de::Error::custom)
    }
}

impl Manifest {
    /// loads the manifest from the current directory, under either name.
    pub fn load() -> Result<Self, Error> {
        Self::load_from(&manifest_in(Path::new("")))
    }

    /// the project's own target, the first one. None without a [target].
    pub fn target(&self) -> Option<&Target> {
        self.targets.first()
    }

    /// every target, in the order that the manifest gives them.
    pub fn targets(&self) -> &[Target] {
        &self.targets
    }

    /// member globs from [target] workspace. empty = not a workspace root.
    pub fn workspace_members(&self) -> &[String] {
        self.target()
            .map(|target| target.workspace.as_slice())
            .unwrap_or(&[])
    }

    /** reads a manifest from disk. its link keys go to the registry API
    calls of this run, so a key on a direct dependency also serves the
    package where it is a transitive dependency. */
    pub fn load_from(path: &Path) -> Result<Self, Error> {
        if !path.exists() {
            return Err(Error::ManifestMissing);
        }
        let text = std::fs::read_to_string(path)?;
        let mut raw: toml::Table = text.parse()?;
        if path
            .file_name()
            .is_some_and(|name| name == LEGACY_MANIFEST_FILE)
        {
            crate::ui::warn_deprecated(LEGACY_MANIFEST_FILE, MANIFEST_FILE);
        }
        for (old, new) in old_spellings(&raw) {
            crate::ui::warn_deprecated(&old, &new);
        }
        let manifest: Manifest = if inherit::inherits(&raw) {
            inherit::apply(&mut raw, path.parent().unwrap_or(Path::new("")))?;
            raw.try_into()?
        } else {
            // from the text, so an error keeps its line and column
            toml::from_str(&text)?
        };
        manifest.validate()?;
        for (alias, dependency) in manifest.all_dependencies() {
            if let Dependency::Registry {
                name,
                key: Some(key),
                ..
            } = dependency
            {
                // the key goes into a header, so it must have the right shape first
                if !registry::is_link_key(key) {
                    return Err(Error::ManifestInvalid(format!(
                        "the key of dependency '{alias}' is not 32 hex characters"
                    )));
                }
                registry::remember_key(name, key);
            }
        }
        Ok(manifest)
    }

    /** a manifest from its text alone, as a git commit holds it. nothing
    there can inherit, since no workspace root is beside it. */
    pub(crate) fn parse(text: &str) -> Result<Self, Error> {
        let manifest: Manifest = toml::from_str(text)?;
        manifest.validate()?;
        Ok(manifest)
    }

    /** the checks that span more than one value, so serde cannot make them.
    [`Manifest::load_from`] runs them, which covers install and publish. */
    fn validate(&self) -> Result<(), Error> {
        for target in &self.targets {
            target.check_requires()?;
        }
        if let Some(key) = self
            .mirrors
            .keys()
            .find(|key| !crate::registry::mirror::KEYS.contains(&key.as_str()))
        {
            return Err(Error::ManifestInvalid(format!(
                "[mirrors] has the key '{key}'; embr mirrors to {}",
                crate::registry::mirror::KEYS.join(", ")
            )));
        }
        for (key, mirror) in &self.mirrors {
            mirror.check(key)?;
        }
        /* embr prints these names, and a script name comes before the
        command it runs. a carriage return or an escape sequence in one
        hides the line that follows it */
        let tables: [(&str, Vec<&String>); 4] = [
            ("dependencies", self.dependencies.keys().collect()),
            ("dev-dependencies", self.dev_dependencies.keys().collect()),
            ("peer-dependencies", self.peer_dependencies.keys().collect()),
            ("scripts", self.scripts.keys().collect()),
        ];
        for (table, names) in tables {
            if let Some(name) = names
                .into_iter()
                .find(|name| name.chars().any(char::is_control))
            {
                return Err(Error::ManifestInvalid(format!(
                    "[{table}] has the key '{}', which holds a control character",
                    name.escape_default()
                )));
            }
        }
        let overrides = self
            .overrides
            .iter()
            .filter_map(|(key, value)| match value {
                Override::Specifier(dependency) => {
                    Some((format!("override '{key}'"), &**dependency))
                }
                Override::Alias(_) => None,
            });
        for (entry, dependency) in self
            .all_dependencies()
            .chain(&self.peer_dependencies)
            .map(|(alias, dependency)| (format!("dependency '{alias}'"), dependency))
            .chain(overrides)
        {
            if let Some(key) = dependency.unknown_keys().next() {
                return Err(Error::ManifestInvalid(format!(
                    "{entry} has the key '{key}', which a {} entry does not take",
                    dependency.form()
                )));
            }
        }
        for (alias, dependency) in self.all_dependencies().chain(&self.peer_dependencies) {
            if let Dependency::Git {
                git,
                rev,
                tag,
                branch,
                path,
                ..
            } = dependency
            {
                let invalid = |reason: String| {
                    Error::ManifestInvalid(format!("dependency '{alias}' {reason}"))
                };
                if path.is_some() {
                    return Err(invalid("has `path` and `git`; use one".to_string()));
                }
                let references = [rev, tag, branch].into_iter().flatten();
                if references.clone().count() > 1 {
                    return Err(invalid(
                        "has more than one of `rev`, `tag` and `branch`; use one".to_string(),
                    ));
                }
                // git would read a leading dash as an option
                if references
                    .clone()
                    .any(|reference| reference.starts_with('-'))
                {
                    return Err(invalid(
                        "has a git reference that starts with '-'".to_string(),
                    ));
                }
                crate::registry::index::git::check_url(git).map_err(invalid)?;
            }
            if let Dependency::Registry {
                version, channel, ..
            } = dependency
            {
                match channel {
                    Some(channel) => check_channel(channel)?,
                    /* serde takes an entry with no `version` for the sake
                    of `channel`, so the entry with neither stops here */
                    None if version.is_empty() => {
                        return Err(Error::ManifestInvalid(format!(
                            "dependency '{alias}' has no `version`; give a version requirement, such as \"^\" for the latest, or a `channel`"
                        )));
                    }
                    None => {}
                }
            }
            // the registry part of a path or git entry is what publish writes
            if let Dependency::Path {
                version: Some(version),
                ..
            }
            | Dependency::Git {
                version: Some(version),
                ..
            } = dependency
            {
                parse_version_req(version)?;
            }
        }
        /* an alias names one link file, so it cannot name two entries.
        install would link only one of them */
        for (table, entries) in [
            ("dev-dependencies", &self.dev_dependencies),
            ("peer-dependencies", &self.peer_dependencies),
        ] {
            if let Some(alias) = entries
                .keys()
                .find(|alias| self.dependencies.contains_key(*alias))
            {
                return Err(Error::AliasInBothTables {
                    alias: alias.clone(),
                    table,
                });
            }
        }
        let aliases = self.dependencies.keys().map(String::as_str).collect();
        features::check(&self.features, &aliases).map_err(Error::FeaturesInvalid)?;
        features::check_files(&self.feature_files, &self.features)
            .map_err(Error::FeaturesInvalid)?;
        for (alias, dependency) in self.all_dependencies().chain(&self.peer_dependencies) {
            if let Some(feature) = dependency
                .features()
                .iter()
                .find(|feature| !features::valid_name(feature))
            {
                return Err(Error::FeaturesInvalid(format!(
                    "dependency '{alias}' asks for '{feature}', which is not a feature name"
                )));
            }
        }
        Ok(())
    }

    /** a SHA-256 over what this manifest asks an install for: the project's
    environment and language, [indices], [dependencies],
    [dev-dependencies], [features], [overrides] and [patches]. ember.lock
    keeps it, and `embr install --locked` compares, so a lock that was not
    written for this ember.toml is an error and not a quiet install of the
    old packages.

    it reads the manifest as it loads, so a value that `workspace = true`
    inherits counts, and a comment or the order of the keys does not. the
    tables that resolve nothing stay out: an edit to [scripts] or [package]
    leaves the lock as good as it was. it is a hash of the request, not of
    its meaning: `^1` and `^1.0` differ here, and one install without
    `--locked` writes the new hash. */
    pub fn dependency_hash(&self) -> String {
        #[derive(Serialize)]
        struct Request<'a> {
            environment: Option<&'a str>,
            language: Option<&'a str>,
            indices: &'a BTreeMap<String, String>,
            dependencies: &'a BTreeMap<String, Dependency>,
            dev_dependencies: &'a BTreeMap<String, Dependency>,
            features: &'a features::Features,
            overrides: &'a BTreeMap<String, Override>,
            patches: &'a BTreeMap<String, String>,
        }
        let target = self.target();
        let request = Request {
            environment: target.map(|target| target.environment.as_str()),
            language: target.map(|target| target.language.as_str()),
            indices: &self.indices,
            dependencies: &self.dependencies,
            dev_dependencies: &self.dev_dependencies,
            features: &self.features,
            overrides: &self.overrides,
            patches: &self.patches,
        };
        // every map is a BTreeMap, so the JSON has one order
        let text = serde_json::to_string(&request).expect("the dependency tables serialize");
        crate::sys::hash::sha256_hex(text.as_bytes())
    }

    /// [dependencies] and then [dev-dependencies], for the readers that treat both the same.
    pub fn all_dependencies(&self) -> impl Iterator<Item = (&String, &Dependency)> {
        self.dependencies.iter().chain(&self.dev_dependencies)
    }

    /** the folder under packages/ that this project installs `environment`
    to, which also names its require alias. a Luwu project puts the portable
    tree in `luwu`, because its packages are Luwu code that no plain Luau
    runtime runs. the index and the lockfile still say `luau`. */
    pub fn packages_dir(&self, environment: Environment) -> &'static str {
        match environment {
            Environment::Luau
                if self
                    .target()
                    .is_some_and(|target| target.language == Language::Luwu) =>
            {
                "luwu"
            }
            _ => environment.dir_name(),
        }
    }

    /** the default folders that an older embr installed to and this one
    does not, each with the environment that moved out. `packages/luau` held
    the portable packages of a Luwu project up to embr 0.13. */
    pub fn legacy_packages_outs(&self) -> Vec<(std::path::PathBuf, Environment)> {
        let luau = Environment::Luau.dir_name();
        let moved = self.packages_dir(Environment::Luau) != luau;
        moved
            .then(|| {
                (
                    std::path::Path::new("packages").join(luau),
                    Environment::Luau,
                )
            })
            .into_iter()
            .collect()
    }

    /// folder an environment's packages (and their link files) install to.
    pub fn packages_out(&self, environment: Environment) -> std::path::PathBuf {
        let configured = match environment {
            Environment::Roblox => &self.config.roblox_packages_out,
            Environment::Server => &self.config.server_packages_out,
            Environment::Lune => &self.config.lune_packages_out,
            Environment::Luau => &self.config.luau_packages_out,
            Environment::Lute => &self.config.lute_packages_out,
            Environment::Seal => &self.config.seal_packages_out,
            Environment::Zune => &self.config.zune_packages_out,
        };
        match configured {
            Some(dir) => std::path::PathBuf::from(dir),
            None => std::path::Path::new("packages").join(self.packages_dir(environment)),
        }
    }

    /** the require style for packages that install under `context`. only
    Roblox has a `script` to climb from, so the other trees keep strings. */
    pub fn require_style(&self, context: Environment) -> RequireStyle {
        match context {
            Environment::Roblox | Environment::Server => self.config.requires,
            _ => RequireStyle::String,
        }
    }

    /** the `entry` this manifest states for the package `name`, see
    [`Dependency::entry`]. matched case-insensitively, the way package names
    resolve everywhere else. */
    pub fn entry_override(&self, name: &str) -> Option<&str> {
        self.all_dependencies()
            .map(|(_, dependency)| dependency)
            .find(|dependency| dependency.package().eq_ignore_ascii_case(name))
            .and_then(Dependency::entry)
    }

    /** resolves a dependency's `index` key to an index URL. no key = the `default`
    entry under [indices] when the project defines one, embr's own index otherwise. */
    pub fn index_url(&self, index: Option<&str>) -> Result<&str, Error> {
        match index {
            /* the project's own default, then the machine's from
            `embr self default-index`, then ember's */
            None => Ok(self
                .indices
                .get(DEFAULT_INDEX_NAME)
                .map(String::as_str)
                .or_else(|| crate::project::settings::default_index())
                .unwrap_or(DEFAULT_INDEX_URL)),
            Some(key) => self
                .indices
                .get(key)
                .map(String::as_str)
                // the local registry and ember's own index need no [indices] entry
                .or((key == local::NAME).then_some(local::NAME))
                .or((key == EMBER_INDEX_NAME).then_some(DEFAULT_INDEX_URL))
                .ok_or_else(|| Error::UnknownIndex(key.to_string())),
        }
    }

    /// the [package] name, when the manifest declares one at all.
    pub fn name(&self) -> Option<&str> {
        self.package.as_ref().map(|package| package.name.as_str())
    }

    /// "scope/name@version", how embr names this package in its own output. None without a [package] table -- a consuming-only project has no such name.
    pub fn id(&self) -> Option<String> {
        self.package
            .as_ref()
            .map(|package| format!("{}@{}", package.name, package.version))
    }

    /** the `[scripts]` entry named `name`. read side only, used by `embr run`.
    edits go through `edit::ManifestDoc`.

    An entry with nothing in it, `serve = []`, is refused rather than run as a
    no-op: it can only be a half-finished edit, and succeeding silently is the
    one outcome that would hide that. */
    pub fn script(&self, name: &str) -> Result<&Script, Error> {
        let script = self
            .scripts
            .get(name)
            .ok_or_else(|| Error::ScriptMissing(name.to_string()))?;
        if script.commands().is_empty() {
            return Err(Error::ScriptEmpty(name.to_string()));
        }
        Ok(script)
    }
}

/** the deprecated spellings in a manifest's TOML, each as (old, new) for
[`crate::ui::warn_deprecated`]. they still parse in embr 1.x: the serde
aliases and [`Environment::from_embr`] read them. the schema marks the same
spellings deprecated. */
pub(crate) fn old_spellings(raw: &toml::Table) -> Vec<(String, String)> {
    let environment = |value: Option<&toml::Value>| match value.and_then(toml::Value::as_str) {
        Some("shared") => Some((
            "the environment `shared`".to_string(),
            "`roblox`".to_string(),
        )),
        Some("server") => Some((
            "the environment `server`".to_string(),
            "`roblox_server`".to_string(),
        )),
        _ => None,
    };
    let targets: Vec<&toml::Table> = match raw.get("target") {
        Some(toml::Value::Table(target)) => vec![target],
        Some(toml::Value::Array(targets)) => {
            targets.iter().filter_map(toml::Value::as_table).collect()
        }
        _ => Vec::new(),
    };
    let mut found = Vec::new();
    for target in targets {
        for (old, new) in [
            ("include", "includes"),
            ("exclude", "excludes"),
            ("workspace_members", "workspace"),
        ] {
            if target.contains_key(old) {
                found.push((format!("`{old}` in [target]"), format!("`{new}`")));
            }
        }
        found.extend(environment(target.get("environment")));
    }
    if raw
        .get("config")
        .is_some_and(|config| config.get("shared-packages-out").is_some())
    {
        found.push((
            "`shared-packages-out` in [config]".to_string(),
            "`roblox-packages-out`".to_string(),
        ));
    }
    for table in [
        "dependencies",
        "dev-dependencies",
        "peer-dependencies",
        "overrides",
    ] {
        let entries = raw.get(table).and_then(toml::Value::as_table);
        for entry in entries.into_iter().flat_map(toml::Table::values) {
            found.extend(environment(entry.get("target")));
        }
    }
    found
}

/** shape of a GitHub username, 1-39 chars, alphanumeric or dashes, no leading/
trailing/consecutive dash. `[package] authors` must pass this since the registry
appends authors to the scope's owner list on publish for co-ownership and 400s
anything that isn't a username. shape only, account existence is never checked,
so typos still bite. */
pub fn is_github_username(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 39
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
}

/// splits a "scope/name" package identifier. wally allows dashes, so parts accept lowercase letters, digits, dashes, underscores.
pub fn split_package_name(name: &str) -> Result<(&str, &str), Error> {
    let is_valid_part = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    };

    match name.split('/').collect::<Vec<_>>().as_slice() {
        [scope, package] if is_valid_part(scope) && is_valid_part(package) => Ok((scope, package)),
        _ => Err(Error::InvalidPackageName(name.to_string())),
    }
}

/** whether `req` takes `version`. a bare `^` or `*`, the latest, is semver's
STAR, and STAR takes no prerelease. so a package that has published only
prereleases, such as teamfireworks/ink at `0.1.0-rc.2`, matched nothing.
`no_stable` says that the package has no stable version on offer, and then
the latest takes a prerelease too. */
pub fn takes(req: &semver::VersionReq, version: &semver::Version, no_stable: bool) -> bool {
    req.matches(version) || (no_stable && *req == semver::VersionReq::STAR)
}

/** refuses a channel name that the registry does not take: a lowercase
letter, then up to 31 lowercase letters, digits or dashes. `stable` and
`latest` are no channels: a version requirement gives the stable versions. */
pub fn check_channel(channel: &str) -> Result<(), Error> {
    let mut letters = channel.bytes();
    let shaped = letters
        .next()
        .is_some_and(|first| first.is_ascii_lowercase())
        && letters.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && channel.len() <= 32;
    if !shaped {
        return Err(Error::ChannelInvalid {
            channel: channel.to_string(),
            reason: "a channel name starts with a lowercase letter and has at most 32 lowercase letters, digits and dashes",
        });
    }
    if matches!(channel, "stable" | "latest") {
        return Err(Error::ChannelInvalid {
            channel: channel.to_string(),
            reason: "a version requirement gives the stable versions, so this name is no channel",
        });
    }
    Ok(())
}

/** whether the requirement beside a `channel` takes the version that the
channel names. each channel version is a prerelease, and semver's `^1.3`
takes no prerelease, so the requirement also counts when it takes the
release that the prerelease leads to: `^1.3` takes `1.3.0-beta.2` here and
refuses `2.0.0-beta.1`. */
pub fn takes_channel(req: &semver::VersionReq, version: &semver::Version) -> bool {
    let release = semver::Version::new(version.major, version.minor, version.patch);
    req.matches(version) || req.matches(&release)
}

/// parses a manifest version requirement. bare "^" (or "*") means "latest".
pub fn parse_version_req(req: &str) -> Result<semver::VersionReq, Error> {
    let trimmed = req.trim();
    if trimmed == "^" || trimmed == "*" || trimmed.is_empty() {
        Ok(semver::VersionReq::STAR)
    } else {
        Ok(semver::VersionReq::parse(trimmed)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_latest_takes_a_prerelease_only_where_no_stable_version_is() {
        let rc = semver::Version::parse("0.1.0-rc.2").unwrap();
        let latest = parse_version_req("^").unwrap();
        assert!(takes(&latest, &rc, true));
        assert!(!takes(&latest, &rc, false));
        // a stated requirement keeps semver's own rule either way
        let caret = parse_version_req("^0.1.0").unwrap();
        assert!(!takes(&caret, &rc, true));
        let exact = parse_version_req("=0.1.0-rc.2").unwrap();
        assert!(takes(&exact, &rc, false));
    }

    #[test]
    fn a_channel_name_is_short_and_lowercase_and_a_requirement_guards_it() {
        for name in ["beta", "rc", "next-2", "a"] {
            assert!(check_channel(name).is_ok(), "{name}");
        }
        let long = "a".repeat(33);
        for name in [
            "", "Beta", "2x", "-x", "be ta", "b.1", "stable", "latest", &long,
        ] {
            assert!(check_channel(name).is_err(), "{name}");
        }
        assert!(check_channel(&"a".repeat(32)).is_ok());

        let beta = semver::Version::parse("1.3.0-beta.2").unwrap();
        for (req, takes) in [
            ("", true),
            ("^1.3", true),
            ("^1", true),
            ("^2", false),
            ("=1.3.0-beta.2", true),
            ("~1.2", false),
        ] {
            let req = parse_version_req(req).unwrap();
            assert_eq!(takes_channel(&req, &beta), takes, "{req}");
        }
    }

    #[test]
    fn a_registry_entry_has_a_version_or_a_channel() {
        let parse = |entry: &str| Manifest::parse(&format!("[dependencies]\nx = {entry}\n"));
        let channel = parse(r#"{ name = "a/x", channel = "beta" }"#).unwrap();
        assert_eq!(channel.dependencies["x"].channel(), Some("beta"));
        assert!(parse(r#"{ name = "a/x", version = "^1", channel = "beta" }"#).is_ok());
        let error = parse(r#"{ name = "a/x" }"#).unwrap_err().to_string();
        assert!(error.contains("has no `version`"), "{error}");
        let error = parse(r#"{ name = "a/x", channel = "Stable" }"#).unwrap_err();
        assert!(matches!(error, Error::ChannelInvalid { .. }), "{error}");
        // a path entry takes no channel
        assert!(parse(r#"{ path = "../x", channel = "beta" }"#).is_err());

        /* the hash that `--locked` compares has the channel, and a manifest
        with no channel hashes as it did before the key */
        let plain = parse(r#"{ name = "a/x", version = "^1" }"#).unwrap();
        let with = parse(r#"{ name = "a/x", version = "^1", channel = "beta" }"#).unwrap();
        assert_ne!(plain.dependency_hash(), with.dependency_hash());
        let text = serde_json::to_string(&plain.dependencies).unwrap();
        assert_eq!(text, r#"{"x":{"name":"a/x","version":"^1"}}"#);
    }

    /// an empty dir holding the given manifest names.
    fn scratch(name: &str, files: &[&str]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("embr-test-manifest-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for file in files {
            std::fs::write(dir.join(file), "[dependencies]\n").unwrap();
        }
        dir
    }

    #[test]
    fn the_current_manifest_wins_over_the_legacy_one() {
        let dir = scratch("prefers-current", &[MANIFEST_FILE, LEGACY_MANIFEST_FILE]);
        assert_eq!(manifest_in(&dir), dir.join(MANIFEST_FILE));
    }

    #[test]
    fn a_project_from_before_the_rename_still_resolves() {
        let dir = scratch("legacy-only", &[LEGACY_MANIFEST_FILE]);
        assert_eq!(manifest_in(&dir), dir.join(LEGACY_MANIFEST_FILE));
    }

    #[test]
    fn with_no_manifest_at_all_the_current_name_is_reported() {
        let dir = scratch("neither", &[]);
        // so "no ember.toml found" names the file the user should expect
        assert_eq!(manifest_in(&dir), dir.join(MANIFEST_FILE));
    }

    #[test]
    fn both_manifest_names_pack_and_publish_as_manifests() {
        assert!(is_manifest(Path::new(MANIFEST_FILE)));
        assert!(is_manifest(Path::new(LEGACY_MANIFEST_FILE)));
        assert!(!is_manifest(Path::new("src/init.luau")));
        // a nested manifest is a dependency's, not this project's
        assert!(!is_manifest(Path::new("packages/dep/ember.toml")));
    }

    #[test]
    fn parses_full_manifest() {
        let manifest: Manifest = toml::from_str(
            r#"
            [package]
            name = "scope/name"
            version = "0.1.0"
            authors = ["Someone"]
            license = "MIT"

            [target]
            environment = "lune"
            main = "src/init.luau"

            [indices]
            wally = "https://github.com/UpliftGames/wally-index"

            [dependencies]
            Chief = { name = "chief/core", version = "^" }
            Other = { name = "user/other_package", version = "^", index = "wally" }

            [tools]
            stylua = "johnnymorganz/stylua@2.0.0"
            StyLua = "JohnnyMorganz/StyLua@2.1.0"

            [scripts]
            build = "rojo build -o game.rbxl"
            "#,
        )
        .unwrap();

        assert_eq!(manifest.name(), Some("scope/name"));
        assert_eq!(manifest.id().as_deref(), Some("scope/name@0.1.0"));
        assert_eq!(manifest.target().unwrap().environment, Environment::Lune);
        assert!(matches!(
            &manifest.dependencies["Chief"],
            Dependency::Registry { index: None, .. }
        ));
        assert!(matches!(
            &manifest.dependencies["Other"],
            Dependency::Registry { index: Some(index), .. } if index == "wally"
        ));
        assert_eq!(manifest.tools["stylua"].repository, "johnnymorganz/stylua");
        assert_eq!(manifest.tools["stylua"].version, "2.0.0");
        assert_eq!(manifest.tools["StyLua"].repository, "JohnnyMorganz/StyLua");
        assert_eq!(manifest.tools["StyLua"].version, "2.1.0");
        assert_eq!(
            manifest.script("build").unwrap().commands(),
            ["rojo build -o game.rbxl"]
        );
        assert!(matches!(
            manifest.script("test"),
            Err(Error::ScriptMissing(_))
        ));
    }

    #[test]
    fn scripts_take_a_string_or_a_list() {
        let manifest: Manifest = toml::from_str(
            r#"
            [package]
            name = "scope/name"
            version = "0.1.0"

            [scripts]
            build = "rojo build -o game.rbxl"
            serve = ["larvae process -w", "rojo serve .larvae/build.project.json"]
            empty = []
            "#,
        )
        .unwrap();

        // one command either way, so callers never special-case the shape
        assert_eq!(
            manifest.script("build").unwrap().commands(),
            ["rojo build -o game.rbxl"]
        );
        assert_eq!(
            manifest.script("serve").unwrap().commands(),
            ["larvae process -w", "rojo serve .larvae/build.project.json"]
        );

        // an empty list is an unfinished edit, not a script that does nothing
        assert!(matches!(
            manifest.script("empty"),
            Err(Error::ScriptEmpty(name)) if name == "empty"
        ));
        assert!(matches!(
            manifest.script("absent"),
            Err(Error::ScriptMissing(_))
        ));

        // both forms survive a write, each keeping the shape it was written in
        let serialized = toml::to_string(&manifest).unwrap();
        let reparsed: Manifest = toml::from_str(&serialized).unwrap();
        assert_eq!(reparsed.scripts, manifest.scripts);
        assert!(matches!(reparsed.scripts["build"], Script::Single(_)));
        assert!(matches!(reparsed.scripts["serve"], Script::Parallel(_)));
    }

    #[test]
    fn resolves_index_urls() {
        let manifest: Manifest = toml::from_str(
            r#"
            [package]
            name = "scope/name"
            version = "0.1.0"

            [indices]
            wally = "https://example.com/wally-index"
            "#,
        )
        .unwrap();

        // no `default` key, bare deps fall back to embr's own index.
        assert_eq!(manifest.index_url(None).unwrap(), DEFAULT_INDEX_URL);
        assert_eq!(
            manifest.index_url(Some("wally")).unwrap(),
            "https://example.com/wally-index"
        );
        assert!(matches!(
            manifest.index_url(Some("missing")),
            Err(Error::UnknownIndex(_))
        ));
    }

    /** `ember` names ember's own index with no [indices] entry, even where a
    `default` key sends bare dependencies elsewhere. a project key of the
    same name wins, as it does for `local`. */
    #[test]
    fn ember_names_its_own_index() {
        let pesde_default: Manifest =
            toml::from_str("[indices]\ndefault = \"https://github.com/pesde-pkg/index\"\n")
                .unwrap();
        assert_eq!(
            pesde_default.index_url(Some(EMBER_INDEX_NAME)).unwrap(),
            DEFAULT_INDEX_URL
        );
        assert_eq!(
            pesde_default.index_url(None).unwrap(),
            "https://github.com/pesde-pkg/index"
        );

        let keyed: Manifest =
            toml::from_str("[indices]\nember = \"https://example.com/index\"\n").unwrap();
        assert_eq!(
            keyed.index_url(Some(EMBER_INDEX_NAME)).unwrap(),
            "https://example.com/index"
        );
    }

    #[test]
    fn default_index_key_resolves_bare_dependencies() {
        let manifest: Manifest = toml::from_str(
            r#"
            [package]
            name = "scope/name"
            version = "0.1.0"

            [indices]
            default = "https://example.com/my-index"
            "#,
        )
        .unwrap();

        assert_eq!(
            manifest.index_url(None).unwrap(),
            "https://example.com/my-index"
        );
    }

    /// #43: `[config] requires` picks the style, and only Roblox trees take instances.
    #[test]
    fn require_style_applies_to_roblox_trees() {
        let parse = |config: &str| {
            toml::from_str::<Manifest>(&format!(
                "[package]\nname = \"scope/name\"\nversion = \"0.1.0\"\n\n[config]\n{config}"
            ))
        };

        let manifest = parse("requires = \"instance\"\n").unwrap();
        assert_eq!(
            manifest.require_style(Environment::Roblox),
            RequireStyle::Instance
        );
        assert_eq!(
            manifest.require_style(Environment::Server),
            RequireStyle::Instance
        );
        assert_eq!(
            manifest.require_style(Environment::Lune),
            RequireStyle::String
        );

        let manifest = parse("").unwrap();
        assert_eq!(
            manifest.require_style(Environment::Roblox),
            RequireStyle::String
        );
        assert!(parse("requires = \"dots\"\n").is_err());
    }

    #[test]
    fn packages_out_defaults_and_overrides() {
        let manifest: Manifest = toml::from_str(
            r#"
            [package]
            name = "scope/name"
            version = "0.1.0"

            [config]
            roblox-packages-out = "src/ReplicatedStorage/Packages"
            "#,
        )
        .unwrap();

        assert_eq!(
            manifest.packages_out(Environment::Roblox),
            std::path::PathBuf::from("src/ReplicatedStorage/Packages")
        );
        assert_eq!(
            manifest.packages_out(Environment::Luau),
            std::path::PathBuf::from("packages").join("luau")
        );
        assert_eq!(
            manifest.packages_out(Environment::Lute),
            std::path::PathBuf::from("packages").join("lute")
        );

        // the pre-rename key still points the same environment somewhere else
        let legacy: Manifest = toml::from_str(
            r#"
            [package]
            name = "scope/name"
            version = "0.1.0"

            [config]
            shared-packages-out = "src/ReplicatedStorage/Packages"
            "#,
        )
        .unwrap();
        assert_eq!(
            legacy.packages_out(Environment::Roblox),
            std::path::PathBuf::from("src/ReplicatedStorage/Packages")
        );
        // and is rewritten under the new name whenever embr writes the manifest
        let serialized = toml::to_string(&legacy).unwrap();
        assert!(serialized.contains("roblox-packages-out"), "{serialized}");
        assert!(!serialized.contains("shared-packages-out"), "{serialized}");
    }

    /** a Luwu project installs the portable tree to `packages/luwu`, and
    `packages/luau` becomes a legacy folder for it. a Luau project and a
    Luwu project on another runtime keep their other folders. */
    #[test]
    fn a_luwu_project_installs_the_portable_tree_to_luwu() {
        let project = |target: &str| -> Manifest { toml::from_str(target).unwrap() };
        let luau = project("[target]\nenvironment = \"luau\"\n");
        let luwu = project("[target]\nenvironment = \"luau\"\nlanguage = \"luwu\"\n");
        let seal = project("[target]\nenvironment = \"seal\"\nlanguage = \"luwu\"\n");
        let packages = std::path::Path::new("packages");

        assert_eq!(luau.packages_dir(Environment::Luau), "luau");
        assert_eq!(luau.packages_out(Environment::Luau), packages.join("luau"));
        assert_eq!(luwu.packages_out(Environment::Luau), packages.join("luwu"));
        assert_eq!(seal.packages_out(Environment::Luau), packages.join("luwu"));
        assert_eq!(seal.packages_out(Environment::Seal), packages.join("seal"));

        let legacy = |manifest: &Manifest| -> Vec<std::path::PathBuf> {
            manifest
                .legacy_packages_outs()
                .into_iter()
                .map(|(dir, _)| dir)
                .collect()
        };
        assert!(legacy(&luau).is_empty());
        assert_eq!(legacy(&luwu), [packages.join("luau")]);
    }

    #[test]
    fn translates_environments() {
        assert_eq!(
            Environment::from_pesde("roblox").unwrap(),
            Environment::Roblox
        );
        assert_eq!(
            Environment::from_pesde("roblox_server").unwrap(),
            Environment::Server
        );
        assert_eq!(Environment::from_pesde("lune").unwrap(), Environment::Lune);
        assert!(Environment::from_pesde("nonsense").is_err());
        assert_eq!(
            Environment::from_wally_realm("shared").unwrap(),
            Environment::Roblox
        );
        assert_eq!(
            Environment::from_wally_realm("server").unwrap(),
            Environment::Server
        );
        assert!(Environment::from_wally_realm("lune").is_err());
    }

    /** the rename's compatibility contract. `shared` is what every manifest,
    lockfile and index entry published before it says, so it has to keep
    parsing, in every reader -- while `roblox` is the only spelling embr
    writes, and the only folder name it installs into. */
    #[test]
    fn shared_is_still_read_as_roblox_everywhere() {
        assert_eq!(
            Environment::from_embr("shared").unwrap(),
            Environment::Roblox
        );
        assert_eq!(
            Environment::from_embr("roblox").unwrap(),
            Environment::Roblox
        );
        assert_eq!(Environment::Roblox.dir_name(), "roblox");
        assert_eq!(Environment::Roblox.to_string(), "roblox");

        let manifest: Manifest = toml::from_str(
            "[package]\nname = \"scope/name\"\nversion = \"0.1.0\"\n\n\
             [target]\nenvironment = \"shared\"\n",
        )
        .unwrap();
        assert_eq!(manifest.target().unwrap().environment, Environment::Roblox);
        let serialized = toml::to_string(&manifest).unwrap();
        assert!(
            serialized.contains(r#"environment = "roblox""#),
            "{serialized}"
        );
    }

    /** `roblox_server` is pesde's name, and `server` the name before it.
    the old name parses in every reader, embr writes only the new one, and
    the packages folder keeps the old name so Rojo paths do not move. */
    #[test]
    fn server_is_still_read_as_roblox_server() {
        assert_eq!(
            Environment::from_embr("server").unwrap(),
            Environment::Server
        );
        assert_eq!(
            Environment::from_embr("roblox_server").unwrap(),
            Environment::Server
        );
        assert_eq!(Environment::Server.to_string(), "roblox_server");
        assert_eq!(Environment::Server.dir_name(), "server");

        let old: Manifest = toml::from_str(
            "[config]\nserver-packages-out = \"src/ServerPackages\"\n\n\
             [target]\nenvironment = \"server\"\nlanguage = \"alloy\"\n\n\
             [dependencies]\nChief = { name = \"chief/core\", version = \"^\", target = \"server\" }\n",
        )
        .unwrap();
        let target = old.target().unwrap();
        assert_eq!(target.environment, Environment::Server);
        assert_eq!(target.id(), "roblox_server-alloy");
        assert_eq!(
            dependency_target("Chief", &old.dependencies["Chief"]).unwrap(),
            Some(Environment::Server)
        );
        assert_eq!(
            old.packages_out(Environment::Server),
            std::path::PathBuf::from("src/ServerPackages")
        );
        let bare: Manifest = toml::from_str("").unwrap();
        assert_eq!(
            bare.packages_out(Environment::Server),
            std::path::PathBuf::from("packages").join("server")
        );

        // a new write takes the new name, and keeps the config key
        let written = toml::to_string(&old).unwrap();
        assert!(
            written.contains(r#"environment = "roblox_server""#),
            "{written}"
        );
        assert!(written.contains("server-packages-out"), "{written}");
        let reparsed: Manifest = toml::from_str(&written).unwrap();
        assert_eq!(reparsed.target().unwrap().environment, Environment::Server);
        // the fit rule is unchanged: a roblox_server project takes roblox packages
        assert!(Environment::Server.accepts(Environment::Roblox));
    }

    /** [package] is only what a *publishable* package needs. a project that
    just consumes packages has no name or version to state, and every
    command but `publish` must work without one. */
    #[test]
    fn manifests_without_a_package_table_are_projects() {
        let manifest: Manifest =
            toml::from_str("[dependencies]\nChief = { name = \"chief/core\", version = \"^\" }\n")
                .unwrap();

        assert!(manifest.package.is_none());
        assert_eq!(manifest.name(), None);
        assert_eq!(manifest.id(), None);
        assert_eq!(manifest.dependencies.len(), 1);

        // an absent table stays absent on write, it isn't invented as empty
        let serialized = toml::to_string(&manifest).unwrap();
        assert!(!serialized.contains("[package]"), "{serialized}");
        // ...and an entirely empty manifest is a valid project too
        let empty: Manifest = toml::from_str("").unwrap();
        assert!(empty.package.is_none() && empty.dependencies.is_empty());
    }

    /** an `entry` states which module of a package its link points at, for the
    ones that name none themselves, `synttx/vow` being the case that asked for
    it. keyed by package rather than alias, so it reaches that package wherever
    it turns up, including a dependent's nested link to it. */
    #[test]
    fn entries_are_stated_per_package() {
        let manifest: Manifest = toml::from_str(
            r#"
            [dependencies]
            Vow = { name = "synttx/vow", version = "^", entry = "src/vow" }
            Plain = { name = "acme/plain", version = "^" }
            Member = { workspace = "acme/member", entry = "src" }
            "#,
        )
        .unwrap();

        assert_eq!(manifest.entry_override("synttx/vow"), Some("src/vow"));
        // package names resolve case-insensitively everywhere else too
        assert_eq!(manifest.entry_override("Synttx/Vow"), Some("src/vow"));
        assert_eq!(manifest.entry_override("acme/member"), Some("src"));
        // an entry nobody stated, and a package this manifest never mentions
        assert_eq!(manifest.entry_override("acme/plain"), None);
        assert_eq!(manifest.entry_override("acme/absent"), None);

        // survives a write, and stays absent for the entries that stated none
        let serialized = toml::to_string(&manifest).unwrap();
        assert!(serialized.contains(r#"entry = "src/vow""#), "{serialized}");
        let reparsed: Manifest = toml::from_str(&serialized).unwrap();
        assert_eq!(reparsed.entry_override("synttx/vow"), Some("src/vow"));
        assert_eq!(reparsed.entry_override("acme/plain"), None);
    }

    #[test]
    fn dependency_targets_are_limited_to_the_roblox_trees() {
        let manifest: Manifest = toml::from_str(
            r#"
            [dependencies]
            Chief = { name = "chief/core", version = "^", target = "server" }
            Legacy = { name = "acme/legacy", version = "^", target = "shared" }
            Plain = { name = "acme/plain", version = "^" }
            Member = { workspace = "acme/member", target = "server" }
            Runtime = { name = "acme/runtime", version = "^", target = "lune" }
            Typo = { name = "acme/typo", version = "^", target = "sever" }
            "#,
        )
        .unwrap();

        let target = |alias: &str| dependency_target(alias, &manifest.dependencies[alias]);
        assert_eq!(target("Chief").unwrap(), Some(Environment::Server));
        // `shared` reads as `roblox` here like everywhere else
        assert_eq!(target("Legacy").unwrap(), Some(Environment::Roblox));
        assert_eq!(target("Plain").unwrap(), None);
        // workspace specifiers take one too, so it can't be silently ignored
        assert_eq!(target("Member").unwrap(), Some(Environment::Server));

        /* any environment can be targeted: a `target` that matches the
        package marks a cross-environment dependency as on purpose */
        assert_eq!(target("Runtime").unwrap(), Some(Environment::Lune));
        /* a typo is refused and names the entry: an untagged-enum "matched
        no variant" would not */
        assert!(
            matches!(target("Typo"), Err(Error::DependencyTargetInvalid { alias: named, .. }) if named == "Typo"),
            "Typo should be rejected"
        );

        // the key round-trips, so `embr publish` doesn't silently drop it
        let serialized = toml::to_string(&manifest).unwrap();
        assert!(serialized.contains(r#"target = "server""#), "{serialized}");
        let reparsed: Manifest = toml::from_str(&serialized).unwrap();
        assert_eq!(
            dependency_target("Chief", &reparsed.dependencies["Chief"]).unwrap(),
            Some(Environment::Server)
        );
    }

    /** a key that the form of an entry does not take is an error that
    names the key and the entry. the untagged match used to drop it. */
    #[test]
    fn an_unknown_key_on_any_dependency_form_is_an_error() {
        for (table, entry, key, form) in [
            (
                "dependencies",
                r#"{ path = "../lib", featurs = ["x"] }"#,
                "featurs",
                "path",
            ),
            (
                "dependencies",
                r#"{ git = "https://github.com/acme/ui", optional = true }"#,
                "optional",
                "git",
            ),
            (
                "dependencies",
                r#"{ name = "acme/ui", version = "^1", optinal = true }"#,
                "optinal",
                "registry",
            ),
            (
                "dependencies",
                r#"{ workspace = "acme/core", optional = true }"#,
                "optional",
                "workspace",
            ),
            (
                "dev-dependencies",
                r#"{ path = "../lib", key = "x" }"#,
                "key",
                "path",
            ),
            (
                "peer-dependencies",
                r#"{ name = "acme/ui", version = "^1", tag = "v1" }"#,
                "tag",
                "registry",
            ),
        ] {
            let error = Manifest::parse(&format!("[{table}]\nlib = {entry}\n")).unwrap_err();
            assert_eq!(
                error.to_string(),
                format!(
                    "Invalid ember.toml: dependency 'lib' has the key '{key}', which a {form} entry does not take"
                )
            );
        }
        let error = Manifest::parse(
            "[dependencies]\nui = { name = \"acme/ui\", version = \"^1\" }\n\n\
             [overrides]\n\"ui.core\" = { name = \"acme/core\", version = \"^2\", index_url = \"y\" }\n",
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("override 'ui.core' has the key 'index_url'"),
            "{error}"
        );
    }

    /// each deprecated spelling gives one (old, new) pair for its warning.
    #[test]
    fn old_spellings_name_their_new_spelling() {
        let raw: toml::Table = "[[target]]\nenvironment = \"shared\"\ninclude = [\"src\"]\n\
             workspace_members = [\"places/*\"]\n\n\
             [[target]]\nenvironment = \"server\"\nexclude = [\"x\"]\n\n\
             [config]\nshared-packages-out = \"packages/shared\"\n\n\
             [dependencies]\nlapis = { name = \"a/lapis\", version = \"^1\", target = \"server\" }\n\
             plain = { name = \"a/plain\", version = \"^1\", target = \"roblox\" }\n"
            .parse()
            .unwrap();
        let new: Vec<String> = old_spellings(&raw)
            .into_iter()
            .map(|(_, new)| new)
            .collect();
        assert_eq!(
            new,
            [
                "`includes`",
                "`workspace`",
                "`roblox`",
                "`excludes`",
                "`roblox_server`",
                "`roblox-packages-out`",
                "`roblox_server`",
            ]
        );
        let current: toml::Table = "[target]\nenvironment = \"roblox\"\nincludes = [\"src\"]\n"
            .parse()
            .unwrap();
        assert!(old_spellings(&current).is_empty());
    }

    /// a path or git entry takes `features` and `default-features`, and keeps them on a write.
    #[test]
    fn path_and_git_entries_pick_features() {
        let manifest = Manifest::parse(
            "[dependencies]\n\
             lib = { path = \"../lib\", features = [\"fast\"], default-features = false }\n\
             ui = { git = \"https://github.com/acme/ui\", tag = \"v1\", features = [\"dark\"] }\n",
        )
        .unwrap();
        assert_eq!(manifest.dependencies["lib"].features(), ["fast"]);
        assert!(!manifest.dependencies["lib"].default_features());
        assert_eq!(manifest.dependencies["ui"].features(), ["dark"]);
        assert!(manifest.dependencies["ui"].default_features());
        let written = toml::to_string(&manifest).unwrap();
        assert!(written.contains("default-features = false"), "{written}");
        assert_eq!(written.matches("features = [").count(), 2, "{written}");
    }

    #[test]
    fn parses_workspace_manifests_and_dependencies() {
        /* the chief repo's shape, private root listing member globs, members
        depending on each other with workspace specifiers. */
        let root: Manifest = toml::from_str(
            r#"
            [package]
            name = "chief/root"
            version = "0.0.0"
            private = true

            [target]
            environment = "roblox"
            workspace = ["packages/*", "!packages/legacy"]
            "#,
        )
        .unwrap();
        assert!(root.package.as_ref().unwrap().private);
        // a root needs a [target] but no `main`. members carry the code.
        assert!(root.target().unwrap().main.is_none());
        assert_eq!(root.workspace_members(), ["packages/*", "!packages/legacy"]);

        // pesde's spelling still parses so converted repos keep working.
        let aliased: Manifest = toml::from_str(
            r#"
            [package]
            name = "chief/root"
            version = "0.0.0"

            [target]
            environment = "roblox"
            workspace_members = ["packages/*"]
            "#,
        )
        .unwrap();
        assert_eq!(aliased.workspace_members(), ["packages/*"]);

        let member: Manifest = toml::from_str(
            r#"
            [package]
            name = "chief/dependencies"
            version = "0.1.0"

            [dependencies]
            core = { workspace = "chief/core", version = "^" }
            pinned = { workspace = "chief/bin" }
            "#,
        )
        .unwrap();
        assert!(matches!(
            &member.dependencies["core"],
            Dependency::Workspace { workspace, version, .. }
                if workspace == "chief/core" && version == "^"
        ));
        // version defaults to "^", pesde's default version type.
        assert!(matches!(
            &member.dependencies["pinned"],
            Dependency::Workspace { version, .. } if version == "^"
        ));

        // not-a-workspace manifests don't accidentally gain the fields.
        let plain: Manifest = toml::from_str(
            r#"
            [package]
            name = "scope/name"
            version = "0.1.0"
            "#,
        )
        .unwrap();
        assert!(!plain.package.as_ref().unwrap().private);
        assert!(plain.workspace_members().is_empty());
        let serialized = toml::to_string(&plain).unwrap();
        assert!(!serialized.contains("private"));
        assert!(!serialized.contains("workspace"));
    }

    #[test]
    fn workspace_version_reqs_follow_pesde_rules() {
        let version = semver::Version::new(2, 1, 5);
        assert_eq!(workspace_version_req("^", &version).unwrap(), "^2.1.5");
        assert_eq!(workspace_version_req("~", &version).unwrap(), "~2.1.5");
        assert_eq!(workspace_version_req("=", &version).unwrap(), "=2.1.5");
        assert_eq!(workspace_version_req("*", &version).unwrap(), "*");
        assert_eq!(workspace_version_req("", &version).unwrap(), "^2.1.5");
        // a full requirement passes through unchanged.
        assert_eq!(workspace_version_req("^2.1.0", &version).unwrap(), "^2.1.0");
        assert!(workspace_version_req("not a req", &version).is_err());
    }

    #[test]
    fn patch_keys_split_at_the_first_at_sign() {
        let (name, version) = patch_key("chief/traits@0.2.0").unwrap();
        assert_eq!(name, "chief/traits");
        assert_eq!(version, semver::Version::new(0, 2, 0));
        // round trips, formatting the parts gives the key back
        assert_eq!(format!("{name}@{version}"), "chief/traits@0.2.0");

        /* build metadata lives inside the version, not treated as some
        suffix of the key */
        let (name, version) = patch_key("acme/foo@1.0.0+build.5").unwrap();
        assert_eq!(name, "acme/foo");
        assert_eq!(version.to_string(), "1.0.0+build.5");
        assert_eq!(format!("{name}@{version}"), "acme/foo@1.0.0+build.5");

        // prereleases are exact versions too
        assert!(patch_key("acme/foo@1.0.0-rc.1").is_ok());

        for bad in [
            "chief/traits",        // no @
            "chief/traits@",       // empty version
            "chief/traits@^0.2.0", // a range is not one archive
            "chief/traits@0.2",    // not a full version
            "traits@0.2.0",        // not scope/name
            "Chief/Traits@0.2.0",  // uppercase names are invalid
            "@0.2.0",
        ] {
            assert!(
                matches!(patch_key(bad), Err(Error::PatchKeyInvalid { .. })),
                "{bad:?} should be rejected"
            );
        }
    }

    #[test]
    fn patch_paths_stay_inside_the_project() {
        assert!(patch_path("k", "patches/chief_traits@0.2.0.patch").is_ok());
        assert!(patch_path("k", "./patches/x.patch").is_ok());
        // dipping down then back up is fine as long as it never escapes
        assert!(patch_path("k", "patches/../patches/x.patch").is_ok());

        for bad in ["", "/etc/x.patch", "../x.patch", "patches/../../x.patch"] {
            assert!(
                matches!(patch_path("k", bad), Err(Error::PatchPathInvalid { .. })),
                "{bad:?} should be rejected"
            );
        }
        #[cfg(windows)]
        assert!(patch_path("k", "C:\\x.patch").is_err());
    }

    #[test]
    fn recognizes_github_username_shapes() {
        for name in ["octocat", "Luau-PM", "a", "user123", "x-1-y"] {
            assert!(is_github_username(name), "{name:?} should be accepted");
        }
        for name in [
            "",
            "-octocat",
            "octocat-",
            "double--dash",
            "with space",
            "name@example.com",
            "Jane Doe <jane@example.com>",
            "under_score",
            &"a".repeat(40),
        ] {
            assert!(!is_github_username(name), "{name:?} should be rejected");
        }
    }

    #[test]
    fn splits_package_names() {
        assert_eq!(
            split_package_name("evaera/promise").unwrap(),
            ("evaera", "promise")
        );
        assert_eq!(
            split_package_name("scope/pkg-name_2").unwrap(),
            ("scope", "pkg-name_2")
        );
        assert!(split_package_name("noslash").is_err());
        assert!(split_package_name("Upper/case").is_err());
        assert!(split_package_name("a/b/c").is_err());
    }

    #[test]
    fn parses_tool_specs() {
        let tool = Tool::parse("  JohnnyMorganz/StyLua@2.0.0  ").unwrap();
        assert_eq!(tool.repository, "JohnnyMorganz/StyLua");
        assert_eq!(tool.version, "2.0.0");
        assert_eq!(tool.to_string(), "JohnnyMorganz/StyLua@2.0.0");
    }

    #[test]
    fn parses_npm_tool_specs() {
        let tool = Tool::parse(" npm:azul-sync@2.4.0 ").unwrap();
        assert_eq!(tool.repository, "npm:azul-sync");
        assert_eq!(tool.version, "2.4.0");
        assert_eq!(tool.npm_package(), Some("azul-sync"));
        assert_eq!(tool.to_string(), "npm:azul-sync@2.4.0");

        // a scoped package keeps its scope, the last '@' starts the version
        let tool = Tool::parse("npm:@acme/cli@1.0.0").unwrap();
        assert_eq!(tool.npm_package(), Some("@acme/cli"));
        assert_eq!(tool.version, "1.0.0");

        // a GitHub tool has no npm package
        assert_eq!(
            Tool::parse("rojo-rbx/rojo@7.4.4").unwrap().npm_package(),
            None
        );

        for spec in [
            "npm:azul-sync",
            "npm:azul-sync@",
            "npm:@acme/cli",
            "npm:@1.0.0",
            "npm:Azul@1.0.0",
            "npm:../evil@1.0.0",
            "npm:a/b@1.0.0",
            "npm:@acme/a/b@1.0.0",
            "npm:a\\b@1.0.0",
            "npm:.hidden@1.0.0",
        ] {
            assert!(
                matches!(Tool::parse(spec), Err(Error::InvalidToolSpec(_))),
                "spec {spec:?} should be rejected"
            );
        }
    }

    #[test]
    fn parses_ember_tool_specs() {
        let tool = Tool::parse(" ember:acme/tool_x@1.2.0-rc.1 ").unwrap();
        assert_eq!(tool.repository, "ember:acme/tool_x");
        assert_eq!(tool.version, "1.2.0-rc.1");
        assert_eq!(tool.ember_name(), Some("acme/tool_x"));
        assert_eq!(tool.npm_package(), None);
        assert_eq!(tool.to_string(), "ember:acme/tool_x@1.2.0-rc.1");
        // the same text reads back to the same tool
        assert_eq!(Tool::parse(&tool.to_string()).unwrap(), tool);

        // a bare owner/repo stays GitHub, an old manifest keeps its meaning
        assert_eq!(Tool::parse("acme/tool@1.0.0").unwrap().ember_name(), None);

        for spec in [
            "ember:acme/tool",
            "ember:acme/tool@",
            "ember:acme/tool@v1.0.0",
            "ember:acme/tool@1.0",
            "ember:acme/tool@1.0.0@2.0.0",
            "ember:Acme/tool@1.0.0",
            "ember:acme@1.0.0",
            "ember:acme/a/b@1.0.0",
            "ember:../evil@1.0.0",
            "ember:acme/to.ol@1.0.0",
        ] {
            assert!(
                matches!(Tool::parse(spec), Err(Error::InvalidToolSpec(_))),
                "spec {spec:?} should be rejected"
            );
        }
    }

    #[test]
    fn rejects_invalid_tool_specs() {
        for spec in [
            "norepo@1.0",
            "owner/repo",
            "owner/repo@",
            "a/b/c@1.0",
            "@1.0",
            "owner/@1.0",
            "/repo@1.0",
            "owner/repo@1.0@2.0",
            "",
            // path-shaped names must never reach storage_dir
            "../evil@1.0",
            "owner/..@1.0",
            "owner/re\\po@1.0",
        ] {
            assert!(
                matches!(Tool::parse(spec), Err(Error::InvalidToolSpec(_))),
                "spec {spec:?} should be rejected"
            );
        }
    }

    #[test]
    fn tool_round_trips_through_toml() {
        #[derive(Serialize, Deserialize)]
        struct Tools {
            stylua: Tool,
        }

        let tools = Tools {
            stylua: Tool {
                repository: "JohnnyMorganz/StyLua".to_string(),
                version: "2.0.0".to_string(),
            },
        };
        let serialized = toml::to_string(&tools).unwrap();
        assert_eq!(
            serialized.trim(),
            r#"stylua = "JohnnyMorganz/StyLua@2.0.0""#
        );
        let parsed: Tools = toml::from_str(&serialized).unwrap();
        assert_eq!(parsed.stylua, tools.stylua);

        let parsed: Tools =
            toml::from_str(r#"stylua = "ember:johnnymorganz/stylua@2.0.2""#).unwrap();
        assert_eq!(parsed.stylua.ember_name(), Some("johnnymorganz/stylua"));
        assert_eq!(
            toml::to_string(&parsed).unwrap().trim(),
            r#"stylua = "ember:johnnymorganz/stylua@2.0.2""#
        );
    }

    #[test]
    fn includes_and_excludes_round_trip() {
        let manifest: Manifest = toml::from_str(
            r#"
            [package]
            name = "scope/name"
            version = "0.1.0"

            [target]
            environment = "luau"
            includes = ["src", "ember.toml", "README.md"]
            excludes = ["src/tests"]
            "#,
        )
        .unwrap();

        let target = manifest.target().unwrap();
        assert_eq!(target.includes, ["src", "ember.toml", "README.md"]);
        assert_eq!(target.excludes, ["src/tests"]);

        let serialized = toml::to_string(&manifest).unwrap();
        let parsed: Manifest = toml::from_str(&serialized).unwrap();
        let reparsed = parsed.target().unwrap();
        assert_eq!(reparsed.includes, target.includes);
        assert_eq!(reparsed.excludes, target.excludes);

        // the singular spellings parse too.
        let aliased: Manifest = toml::from_str(
            r#"
            [package]
            name = "scope/name"
            version = "0.1.0"

            [target]
            environment = "luau"
            include = ["src"]
            exclude = ["tests"]
            "#,
        )
        .unwrap();
        assert_eq!(aliased.target().unwrap().includes, ["src"]);
        assert_eq!(aliased.target().unwrap().excludes, ["tests"]);

        // absent lists stay absent on write.
        let bare: Manifest = toml::from_str(
            r#"
            [package]
            name = "scope/name"
            version = "0.1.0"

            [target]
            environment = "luau"
            "#,
        )
        .unwrap();
        assert!(bare.target().unwrap().includes.is_empty());
        let serialized = toml::to_string(&bare).unwrap();
        assert!(!serialized.contains("includes"));
        assert!(!serialized.contains("excludes"));
    }

    #[test]
    fn parses_studio_place_ids() {
        let manifest: Manifest = toml::from_str(
            r#"
            [package]
            name = "scope/name"
            version = "0.1.0"

            [studio]
            universe = 13058
            place = 1818
            "#,
        )
        .unwrap();

        assert_eq!(
            manifest.studio.unwrap().target().unwrap(),
            StudioTarget::Place {
                universe: 13058,
                place: 1818
            }
        );
    }

    #[test]
    fn parses_studio_file() {
        let manifest: Manifest = toml::from_str(
            r#"
            [package]
            name = "scope/name"
            version = "0.1.0"

            [studio]
            file = "place.rbxl"
            "#,
        )
        .unwrap();

        assert_eq!(
            manifest.studio.unwrap().target().unwrap(),
            StudioTarget::File("place.rbxl".to_string())
        );
    }

    #[test]
    fn studio_target_catches_hand_edit_mistakes() {
        let studio = |universe, place, file: Option<&str>| Studio {
            universe,
            place,
            file: file.map(str::to_string),
            ..Default::default()
        };

        // both forms at once is ambiguous, even with only half the IDs.
        assert!(matches!(
            studio(Some(1), Some(2), Some("a.rbxl")).target(),
            Err(Error::StudioConflict)
        ));
        assert!(matches!(
            studio(Some(1), None, Some("a.rbxl")).target(),
            Err(Error::StudioConflict)
        ));

        // one ID without the other.
        assert!(matches!(
            studio(Some(1), None, None).target(),
            Err(Error::StudioIncomplete {
                has: "universe",
                needs: "place"
            })
        ));
        assert!(matches!(
            studio(None, Some(2), None).target(),
            Err(Error::StudioIncomplete {
                has: "place",
                needs: "universe"
            })
        ));

        // nothing at all, zero IDs, blank file path.
        assert!(matches!(
            studio(None, None, None).target(),
            Err(Error::StudioUnconfigured)
        ));
        assert!(matches!(
            studio(Some(0), Some(2), None).target(),
            Err(Error::StudioInvalidId("universe"))
        ));
        assert!(matches!(
            studio(Some(1), Some(0), None).target(),
            Err(Error::StudioInvalidId("place"))
        ));
        assert!(matches!(
            studio(None, None, Some("   ")).target(),
            Err(Error::StudioEmptyFile)
        ));

        // surrounding whitespace in the path is tolerated.
        assert_eq!(
            studio(None, None, Some(" place.rbxl ")).target().unwrap(),
            StudioTarget::File("place.rbxl".to_string())
        );
    }

    #[test]
    fn studio_flags_unknown_keys_without_failing_the_manifest() {
        /* a typo'd key must not break `Manifest::load`, that would take
        install/add/run down with it, but `target()` names it. */
        let manifest: Manifest = toml::from_str(
            r#"
            [package]
            name = "scope/name"
            version = "0.1.0"

            [studio]
            universeId = 13058
            place = 1818
            "#,
        )
        .unwrap();

        assert!(matches!(
            manifest.studio.unwrap().target(),
            Err(Error::StudioUnknownKey(key)) if key == "universeId"
        ));
    }

    #[test]
    fn studio_stays_absent_when_unset() {
        let manifest: Manifest = toml::from_str(
            r#"
            [package]
            name = "scope/name"
            version = "0.1.0"
            "#,
        )
        .unwrap();
        assert!(manifest.studio.is_none());
        assert!(!toml::to_string(&manifest).unwrap().contains("studio"));
    }

    #[test]
    fn expands_override_paths() {
        assert_eq!(
            override_paths("foo.bar").unwrap(),
            [vec!["foo".to_string(), "bar".to_string()]]
        );
        // one key can cover several paths, whitespace around commas is noise
        assert_eq!(
            override_paths("foo.bar, baz.qux.bar").unwrap(),
            [
                vec!["foo".to_string(), "bar".to_string()],
                vec!["baz".to_string(), "qux".to_string(), "bar".to_string()],
            ]
        );

        // a single alias, empty segments, and stray dots are all authoring errors
        for key in ["foo", "foo.", ".bar", "foo..bar", "", "a.b,c"] {
            assert!(
                matches!(override_paths(key), Err(Error::OverrideBadPath(_))),
                "key {key:?} should be rejected"
            );
        }
    }

    #[test]
    fn parses_override_values_in_both_forms() {
        let manifest: Manifest = toml::from_str(
            r#"
            [package]
            name = "scope/name"
            version = "0.1.0"

            [dependencies]
            Bar = { name = "acme/bar", version = "^2" }

            [overrides]
            "foo.bar" = "Bar"
            "foo.baz" = { name = "acme/qux", version = "^1", index = "wally" }
            "#,
        )
        .unwrap();

        assert!(matches!(
            &manifest.overrides["foo.bar"],
            Override::Alias(alias) if alias == "Bar"
        ));
        assert!(matches!(
            &manifest.overrides["foo.baz"],
            Override::Specifier(dependency) if matches!(
                &**dependency,
                Dependency::Registry { name, index, .. }
                    if name == "acme/qux" && index.as_deref() == Some("wally")
            )
        ));

        // absent table stays absent on write
        let bare: Manifest =
            toml::from_str("[package]\nname = \"scope/name\"\nversion = \"0.1.0\"\n").unwrap();
        assert!(!toml::to_string(&bare).unwrap().contains("overrides"));
    }

    #[test]
    fn parses_version_requirements() {
        let latest = parse_version_req("^").unwrap();
        assert!(latest.matches(&semver::Version::new(99, 0, 0)));
        let caret = parse_version_req("^1.2").unwrap();
        assert!(caret.matches(&semver::Version::new(1, 9, 0)));
        assert!(!caret.matches(&semver::Version::new(2, 0, 0)));
        assert!(parse_version_req("not a version").is_err());
    }

    #[test]
    fn language_defaults_to_luau_and_round_trips() {
        let plain: Manifest = toml::from_str("[target]\nenvironment = \"lune\"\n").unwrap();
        assert_eq!(plain.target().unwrap().language, Language::Luau);
        // the default stays out of the file, so existing manifests keep their text
        assert!(!toml::to_string(&plain).unwrap().contains("language"));

        let alloy: Manifest =
            toml::from_str("[target]\nenvironment = \"lune\"\nlanguage = \"alloy\"\n").unwrap();
        assert_eq!(alloy.target().unwrap().language, Language::Alloy);
        assert!(
            toml::to_string(&alloy)
                .unwrap()
                .contains(r#"language = "alloy""#)
        );

        assert!(
            toml::from_str::<Manifest>("[target]\nenvironment = \"lune\"\nlanguage = \"rust\"\n")
                .is_err()
        );
    }

    #[test]
    fn targets_take_one_table_or_several() {
        // one [target] stays one table when embr writes the manifest
        let one: Manifest =
            toml::from_str("[target]\nenvironment = \"roblox\"\nmain = \"src/init.luau\"\n")
                .unwrap();
        assert_eq!(one.targets().len(), 1);
        let written = toml::to_string(&one).unwrap();
        assert!(
            written.contains("[target]") && !written.contains("[[target]]"),
            "{written}"
        );

        // several stay an array of tables, in their order
        let several: Manifest = toml::from_str(
            r#"
            [package]
            name = "acme/multi"
            version = "1.0.0"

            [[target]]
            environment = "roblox"
            main = "src/init.luau"

            [[target]]
            environment = "roblox"
            language = "alloy"
            main = "out/init.luau"

            [[target]]
            environment = "luau"
            language = "luwu"
            main = "src/init.luwu"

            [dependencies]
            Signal = { name = "acme/signal", version = "^1" }
            "#,
        )
        .unwrap();
        let ids = |manifest: &Manifest| -> Vec<String> {
            manifest.targets().iter().map(Target::id).collect()
        };
        assert_eq!(ids(&several), ["roblox", "roblox-alloy", "luau-luwu"]);
        // the first target is the project's own
        assert_eq!(several.target().unwrap().id(), "roblox");

        let written = toml::to_string(&several).unwrap();
        assert_eq!(written.matches("[[target]]").count(), 3, "{written}");
        let reparsed: Manifest = toml::from_str(&written).unwrap();
        assert_eq!(ids(&reparsed), ids(&several));
        assert_eq!(reparsed.targets()[1].main.as_deref(), Some("out/init.luau"));
        assert_eq!(reparsed.dependencies.len(), 1);

        // no target stays absent
        let none: Manifest = toml::from_str("").unwrap();
        assert!(none.target().is_none() && none.targets().is_empty());
        assert!(!toml::to_string(&none).unwrap().contains("target"));
    }

    #[test]
    fn two_targets_with_one_id_are_refused() {
        // `shared` is `roblox`, so these two are one ID
        let error = toml::from_str::<Manifest>(
            "[[target]]\nenvironment = \"roblox\"\n\n[[target]]\nenvironment = \"shared\"\n",
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("two targets have the ID 'roblox'"),
            "{error}"
        );

        // one environment in two languages is two IDs
        assert!(
            toml::from_str::<Manifest>(
                "[[target]]\nenvironment = \"roblox\"\n\n\
                 [[target]]\nenvironment = \"roblox\"\nlanguage = \"loom\"\n",
            )
            .is_ok()
        );
        // a bad value inside an array table still names itself
        let error = toml::from_str::<Manifest>("[[target]]\nenvironment = \"mars\"\n")
            .unwrap_err()
            .to_string();
        assert!(error.contains("mars"), "{error}");
    }

    #[test]
    fn target_ids_name_the_language_unless_it_is_luau() {
        let id = |environment: &str, language: &str| {
            toml::from_str::<Manifest>(&format!(
                "[target]\nenvironment = \"{environment}\"\nlanguage = \"{language}\"\n"
            ))
            .unwrap()
            .target()
            .unwrap()
            .id()
        };
        assert_eq!(id("roblox", "luau"), "roblox");
        assert_eq!(id("shared", "luau"), "roblox");
        assert_eq!(id("lune", "luau"), "lune");
        assert_eq!(id("roblox", "alloy"), "roblox-alloy");
        assert_eq!(id("roblox", "loom"), "roblox-loom");
        assert_eq!(id("luau", "luwu"), "luau-luwu");
    }

    #[test]
    fn seal_and_zune_install_to_their_own_folders() {
        let manifest: Manifest = toml::from_str(
            "[config]\nzune-packages-out = \"deps\"\n\n[target]\nenvironment = \"seal\"\n",
        )
        .unwrap();
        assert_eq!(manifest.target().unwrap().environment, Environment::Seal);
        assert_eq!(
            manifest.packages_out(Environment::Seal),
            std::path::PathBuf::from("packages").join("seal")
        );
        assert_eq!(
            manifest.packages_out(Environment::Zune),
            std::path::PathBuf::from("deps")
        );
        for environment in Environment::ALL {
            assert_eq!(
                Environment::from_embr(environment.as_str()).unwrap(),
                environment
            );
        }
    }

    /// a manifest parsed and validated, as [`Manifest::load_from`] reads it.
    fn validated(text: &str) -> Result<Manifest, Error> {
        let manifest: Manifest = toml::from_str(text)?;
        manifest.validate()?;
        Ok(manifest)
    }

    #[test]
    fn requires_takes_the_runtime_and_the_language() {
        let manifest = validated(
            "[target]\nenvironment = \"lune\"\nlanguage = \"alloy\"\n\
             requires = { lune = \">=0.9.0\", alloy = \"^0.4.0\" }\n",
        )
        .unwrap();
        let target = manifest.target().unwrap();
        assert_eq!(target.requires["lune"], ">=0.9.0");
        assert_eq!(target.requires["alloy"], "^0.4.0");

        // it survives a write, and stays out of the file when empty
        let written = toml::to_string(&manifest).unwrap();
        assert!(written.contains("alloy = \"^0.4.0\""), "{written}");
        assert_eq!(
            toml::from_str::<Manifest>(&written)
                .unwrap()
                .target()
                .unwrap()
                .requires,
            target.requires
        );
        assert!(
            !toml::to_string(&validated("[target]\nenvironment = \"lune\"\n").unwrap())
                .unwrap()
                .contains("requires")
        );

        // each [[target]] has its own, checked against its own keys
        let several = validated(
            "[[target]]\nenvironment = \"seal\"\nrequires = { seal = \"^0.8\" }\n\n\
             [[target]]\nenvironment = \"luau\"\nlanguage = \"luwu\"\nrequires = { luwu = \"*\", luau = \"^\" }\n",
        )
        .unwrap();
        assert_eq!(several.targets()[0].requires.len(), 1);
        assert_eq!(several.targets()[1].requires.len(), 2);
        assert_eq!(several.targets()[1].requires_keys(), ["luau", "luwu"]);
        // portable Luau in Luau names `luau` once
        assert_eq!(
            validated("[target]\nenvironment = \"luau\"\nrequires = { luau = \">=0.650.0\" }\n")
                .unwrap()
                .targets()[0]
                .requires_keys(),
            ["luau"]
        );
    }

    #[test]
    fn requires_refuses_other_keys_and_bad_requirements() {
        let error = |text: &str| validated(text).unwrap_err().to_string();

        // a key that is neither the runtime nor the language names itself and the allowed keys
        let other = error(
            "[target]\nenvironment = \"lune\"\nlanguage = \"alloy\"\nrequires = { lute = \"^1\" }\n",
        );
        assert!(
            other.contains("'lute'") && other.contains("the allowed keys are lune, alloy"),
            "{other}"
        );

        // Roblox has no version to ask for, on either side
        for environment in ["roblox", "roblox_server"] {
            let roblox = error(&format!(
                "[target]\nenvironment = \"{environment}\"\nrequires = {{ {environment} = \"^1\" }}\n"
            ));
            assert!(roblox.contains("the allowed keys are luau"), "{roblox}");
        }
        let alloy = validated(
            "[target]\nenvironment = \"roblox\"\nlanguage = \"alloy\"\nrequires = { alloy = \"^0.4\" }\n",
        );
        assert!(alloy.is_ok(), "{alloy:?}");

        // a later [[target]] is checked too
        let later = error(
            "[[target]]\nenvironment = \"lune\"\n\n[[target]]\nenvironment = \"lute\"\nrequires = { lune = \"^1\" }\n",
        );
        assert!(later.contains("target 'lute'"), "{later}");

        let bad =
            error("[target]\nenvironment = \"lune\"\nrequires = { lune = \"not a version\" }\n");
        assert!(
            bad.contains("gives lune 'not a version', which is not a version requirement"),
            "{bad}"
        );
    }

    #[test]
    fn dev_dependencies_take_the_shapes_of_dependencies() {
        let manifest = validated(
            r#"
            [indices]
            wally = "https://github.com/UpliftGames/wally-index"

            [dependencies]
            Signal = { name = "acme/signal", version = "^1" }

            [dev-dependencies]
            lest = { name = "alloy/lest", version = "^0.2.0" }
            TestEZ = { name = "roblox/testez", version = "^0.4", index = "wally" }
            helper = { workspace = "acme/helper", entry = "src" }
            "#,
        )
        .unwrap();
        assert_eq!(manifest.dependencies.len(), 1);
        assert_eq!(manifest.dev_dependencies.len(), 3);
        assert!(matches!(
            &manifest.dev_dependencies["TestEZ"],
            Dependency::Registry { index: Some(index), .. } if index == "wally"
        ));
        assert!(matches!(
            &manifest.dev_dependencies["helper"],
            Dependency::Workspace { .. }
        ));
        // an `entry` on a dev dependency counts like one on a dependency
        assert_eq!(manifest.entry_override("acme/helper"), Some("src"));

        let written = toml::to_string(&manifest).unwrap();
        assert!(written.contains("[dev-dependencies"), "{written}");
        let reparsed: Manifest = toml::from_str(&written).unwrap();
        assert_eq!(reparsed.dev_dependencies.len(), 3);
        // an absent table stays absent
        assert!(
            !toml::to_string(&validated("").unwrap())
                .unwrap()
                .contains("dev-dependencies")
        );
    }

    #[test]
    fn optional_and_peer_dependencies_parse_and_write_back() {
        let manifest = validated(
            r#"
            [dependencies]
            signal = { name = "acme/signal", version = "^1.0.0", optional = true, target = "roblox_server", entry = "src" }
            core = { name = "acme/core", version = "^1.0.0" }

            [peer-dependencies]
            React = { name = "jsdotlua/react", version = "^17.0.0" }
            "#,
        )
        .unwrap();
        assert!(manifest.dependencies["signal"].optional());
        assert_eq!(
            manifest.dependencies["signal"].target(),
            Some("roblox_server")
        );
        assert!(!manifest.dependencies["core"].optional());
        assert_eq!(
            manifest.peer_dependencies["React"].package(),
            "jsdotlua/react"
        );

        let written = toml::to_string(&manifest).unwrap();
        assert!(written.contains("optional = true"), "{written}");
        assert!(written.contains("[peer-dependencies"), "{written}");
        // `optional = false` is the default, so it stays out
        assert_eq!(written.matches("optional").count(), 1, "{written}");
        let reparsed: Manifest = toml::from_str(&written).unwrap();
        assert!(reparsed.dependencies["signal"].optional());
        assert_eq!(reparsed.peer_dependencies.len(), 1);
    }

    /** `[features]` and the consumer keys parse and write back, and the
    manifest check refuses a table with an unknown item or a cycle. */
    #[test]
    fn features_parse_write_back_and_are_checked() {
        let text = r#"
            [dependencies]
            icons = { name = "acme/icons", version = "^1.0.0" }
            ui = { name = "acme/ui", version = "^1.0.0", features = ["dark"], default-features = false }
            core = { name = "acme/core", version = "^1.0.0" }

            [features]
            default = ["pretty"]
            pretty = ["icons", "ui/fast"]
            "#;
        let manifest = validated(text).unwrap();
        assert_eq!(manifest.features["pretty"], ["icons", "ui/fast"]);
        assert_eq!(manifest.dependencies["ui"].features(), ["dark"]);
        assert!(!manifest.dependencies["ui"].default_features());
        assert!(manifest.dependencies["core"].default_features());

        let written = toml::to_string(&manifest).unwrap();
        // the defaults stay out: no empty `features` and no `default-features = true`
        assert_eq!(written.matches("default-features").count(), 1, "{written}");
        assert_eq!(written.matches("features = [").count(), 1, "{written}");
        let reparsed: Manifest = toml::from_str(&written).unwrap();
        assert_eq!(reparsed.features.len(), 2);
        assert!(!reparsed.dependencies["ui"].default_features());

        for (bad, why) in [
            (
                text.replace("\"ui/fast\"", "\"ghost\""),
                "Invalid features in ember.toml: feature 'pretty' lists 'ghost', which is not a feature of this package, an alias in [dependencies], or 'alias/feature'",
            ),
            (
                text.replace("pretty = [", "pretty = [\"loop\", ")
                    .replace("[features]", "[features]\nloop = [\"pretty\"]"),
                "Invalid features in ember.toml: feature 'pretty' turns itself on: pretty > loop > pretty",
            ),
            (
                text.replace("features = [\"dark\"]", "features = [\"dark mode\"]"),
                "Invalid features in ember.toml: dependency 'ui' asks for 'dark mode', which is not a feature name",
            ),
        ] {
            assert_eq!(validated(&bad).unwrap_err().to_string(), why);
        }
    }

    /** `[highlight]` stays as TOML: it parses with keys that this embr
    does not know, it writes back as it was, and a manifest with none
    writes none. publish checks it, not the read. */
    #[test]
    fn highlight_parses_and_writes_back() {
        let text = r##"
            [[highlight.rules]]
            languages = ["alx"]
            type = "keyword"
            before = '\{'
            words = ["#if", "/if"]
            later = "a key of a later embr"
            "##;
        let manifest = validated(text).unwrap();
        let written = toml::to_string(&manifest).unwrap();
        assert!(written.contains("[[highlight.rules]]"), "{written}");
        let reparsed: Manifest = toml::from_str(&written).unwrap();
        assert_eq!(reparsed.highlight, manifest.highlight);
        assert_eq!(
            manifest.highlight.as_ref().unwrap()["rules"][0]["before"].as_str(),
            Some("\\{")
        );
        let plain = toml::to_string(&validated("[features]\nbin = []\n").unwrap()).unwrap();
        assert!(!plain.contains("highlight"), "{plain}");
    }

    /** `[feature-files]` parses, writes back, and goes through the
    manifest check: each name is a feature, and an unknown key fails. */
    #[test]
    fn feature_files_parse_write_back_and_are_checked() {
        let text = r#"
            [features]
            traits = ["bin"]
            bin = []

            [feature-files.traits]
            entry = "src/traits"
            files = ["src/traits"]
            "#;
        let manifest = validated(text).unwrap();
        assert_eq!(manifest.feature_files["traits"].entry, "src/traits");
        let written = toml::to_string(&manifest).unwrap();
        assert!(written.contains("[feature-files.traits]"), "{written}");
        let reparsed: Manifest = toml::from_str(&written).unwrap();
        assert_eq!(reparsed.feature_files, manifest.feature_files);
        // a manifest with none writes none
        let plain = toml::to_string(&validated("[features]\nbin = []\n").unwrap()).unwrap();
        assert!(!plain.contains("feature-files"), "{plain}");

        assert_eq!(
            validated(&text.replace("traits = [\"bin\"]", ""))
                .unwrap_err()
                .to_string(),
            "Invalid features in ember.toml: feature-files.traits: 'traits' is not in [features]; add `traits = []` there"
        );
        let typo = validated(&text.replace("entry =", "main ="))
            .unwrap_err()
            .to_string();
        assert!(typo.contains("unknown field `main`"), "{typo}");
    }

    /** a path or git entry parses as its own shape, also with the keys of
    a registry entry beside it. an ssh URL in the scp form passes, a bad
    URL, `path` beside `git` and two references do not. */
    #[test]
    fn path_and_git_dependencies_parse_and_check() {
        let manifest = validated(
            r#"
            [dependencies]
            lib = { path = "../lib", name = "acme/lib", version = "^1.0.0" }
            ui = { git = "git@github.com:acme/ui.git", tag = "v1.2.0", target = "roblox_server" }

            [dev-dependencies]
            spec = { git = "https://github.com/acme/spec" }
            "#,
        )
        .unwrap();
        assert!(matches!(
            &manifest.dependencies["lib"],
            Dependency::Path { path, version: Some(version), .. } if path == "../lib" && version == "^1.0.0"
        ));
        assert_eq!(manifest.dependencies["lib"].package(), "acme/lib");
        assert!(matches!(
            &manifest.dependencies["ui"],
            Dependency::Git { git, tag: Some(tag), .. } if git == "git@github.com:acme/ui.git" && tag == "v1.2.0"
        ));
        assert_eq!(manifest.dependencies["ui"].target(), Some("roblox_server"));
        assert_eq!(manifest.dev_dependencies["spec"].package(), "");
        let written = toml::to_string(&manifest).unwrap();
        let reparsed: Manifest = toml::from_str(&written).unwrap();
        assert!(
            matches!(&reparsed.dependencies["lib"], Dependency::Path { .. }),
            "{written}"
        );

        for (entry, error) in [
            (
                r#"{ git = "http://github.com/acme/ui" }"#,
                "dependency 'ui' has the git URL 'http://github.com/acme/ui', which is not an https or ssh URL; use https://, ssh:// or user@host:path",
            ),
            (
                r#"{ git = "https://github.com/acme/ui", path = "../ui" }"#,
                "dependency 'ui' has `path` and `git`; use one",
            ),
            (
                r#"{ git = "https://github.com/acme/ui", tag = "v1", branch = "main" }"#,
                "dependency 'ui' has more than one of `rev`, `tag` and `branch`; use one",
            ),
            (
                r#"{ git = "https://github.com/acme/ui", branch = "-x" }"#,
                "dependency 'ui' has a git reference that starts with '-'",
            ),
        ] {
            let found = validated(&format!("[dependencies]\nui = {entry}\n")).unwrap_err();
            assert!(found.to_string().ends_with(error), "{found}");
        }
    }

    #[test]
    fn a_key_with_a_control_character_is_refused() {
        for text in [
            "[scripts]\n\"build\\rtest\" = \"rm -rf x\"\n",
            "[scripts]\n\"a\\u001b[2K\" = \"x\"\n",
            "[dependencies]\n\"lib\\n\" = { name = \"acme/lib\", version = \"^1\" }\n",
            "[dev-dependencies]\n\"lib\\t\" = { name = \"acme/lib\", version = \"^1\" }\n",
        ] {
            let error = validated(text).unwrap_err().to_string();
            assert!(error.contains("control character"), "{text}: {error}");
            assert!(!error.chars().any(char::is_control), "{error:?}");
        }
        assert!(validated("[scripts]\n\"build:all\" = \"x && y\"\n").is_ok());
    }

    #[test]
    fn one_alias_in_both_tables_is_refused() {
        let error = validated(
            "[dependencies]\nlest = { name = \"alloy/lest\", version = \"^0.2\" }\n\n\
             [dev-dependencies]\nlest = { name = \"alloy/lest\", version = \"^0.2\" }\n",
        )
        .unwrap_err();
        assert!(
            matches!(&error, Error::AliasInBothTables { alias, table: "dev-dependencies" } if alias == "lest"),
            "{error}"
        );
        // a peer and a dependency would link one alias twice
        let error = validated(
            "[dependencies]\nreact = { name = \"acme/react\", version = \"^1\" }\n\n\
             [peer-dependencies]\nreact = { name = \"acme/react\", version = \"^1\" }\n",
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "'react' is in [dependencies] and in [peer-dependencies]; an alias goes in one of the two"
        );
        // a peer that the tests also install is the usual shape
        assert!(
            validated(
                "[peer-dependencies]\nreact = { name = \"acme/react\", version = \"^1\" }\n\n\
                 [dev-dependencies]\nreact = { name = \"acme/react\", version = \"^1\" }\n",
            )
            .is_ok()
        );
        // the check is on aliases, not on packages
        assert!(
            validated(
                "[dependencies]\nlest = { name = \"alloy/lest\", version = \"^0.2\" }\n\n\
                 [dev-dependencies]\ntests = { name = \"alloy/lest\", version = \"^0.2\" }\n",
            )
            .is_ok()
        );
    }

    #[test]
    fn fit_rules() {
        use Environment::*;
        // the same environment, portable Luau, and wally's realm rule fit
        assert!(Lune.accepts(Lune));
        assert!(Roblox.accepts(Luau));
        assert!(Seal.accepts(Luau));
        assert!(Server.accepts(Roblox));
        // nothing else does
        // Lune runs Roblox code through its DOM
        assert!(Lune.accepts(Roblox));
        assert!(!Lune.accepts(Server));
        assert!(!Lute.accepts(Roblox));
        assert!(!Roblox.accepts(Server));
        assert!(!Roblox.accepts(Lune));
        assert!(!Luau.accepts(Lune));
        assert!(!Seal.accepts(Lute));

        let all = [
            Language::Luau,
            Language::Alloy,
            Language::Loom,
            Language::Luwu,
        ];
        for project in all {
            for package in all {
                // its own language, or plain Luau, the base every language reads
                assert_eq!(
                    project.accepts(package),
                    package == project || package == Language::Luau,
                    "{project} taking {package}"
                );
            }
        }
    }

    #[test]
    fn the_dependency_hash_moves_with_what_an_install_reads() {
        let hash = |text: &str| toml::from_str::<Manifest>(text).unwrap().dependency_hash();
        let base = "[package]\nname = \"acme/app\"\nversion = \"1.0.0\"\n\n\
                    [dependencies]\na = { name = \"acme/a\", version = \"^1\" }\n\
                    b = { name = \"acme/b\", version = \"^2\" }\n";
        assert_eq!(hash(base).len(), 64);

        // the order of the keys, a comment, and the tables that resolve nothing
        let same = "# a comment\n[scripts]\nbuild = \"rojo build\"\n\n\
                    [tools]\nrojo = \"rojo-rbx/rojo@7.4.4\"\n\n\
                    [dependencies]\nb = { name = \"acme/b\", version = \"^2\" }\n\
                    a = { name = \"acme/a\", version = \"^1\" }\n\n\
                    [package]\nname = \"acme/renamed\"\nversion = \"9.0.0\"\n";
        assert_eq!(hash(base), hash(same));

        for changed in [
            // a requirement, a new dependency, and one that left
            base.replace("^1", "^1.2"),
            format!("{base}c = {{ name = \"acme/c\", version = \"^1\" }}\n"),
            base.replace("b = { name = \"acme/b\", version = \"^2\" }\n", ""),
            format!("{base}\n[dev-dependencies]\nt = {{ name = \"acme/t\", version = \"^1\" }}\n"),
            format!("{base}\n[indices]\nwally = \"https://github.com/UpliftGames/wally-index\"\n"),
            format!("{base}\n[patches]\n\"acme/a@1.0.0\" = \"patches/a.patch\"\n"),
            format!("{base}\n[target]\nenvironment = \"roblox\"\n"),
        ] {
            assert_ne!(hash(base), hash(&changed), "{changed}");
        }
    }

    /// the version of a tool names a folder under ~/.ember/tools.
    #[test]
    fn a_tool_version_that_leaves_its_folder_is_no_tool() {
        for spec in [
            "rojo-rbx/rojo@../../../../tmp/x",
            "rojo-rbx/rojo@7.4.4/../../..",
            "rojo-rbx/rojo@..",
            "rojo-rbx/rojo@C:\\x",
            "rojo-rbx/rojo@/etc",
            "npm:azul-sync@../../x",
            "npm:azul-sync@https://example.com/x.tgz",
        ] {
            assert!(
                matches!(Tool::parse(spec), Err(Error::InvalidToolSpec(_))),
                "{spec}"
            );
        }
        assert!(Tool::parse("rojo-rbx/rojo@7.4.4").is_ok());
        assert!(Tool::parse("acme/tool@release/1.0").is_ok());
        assert!(Tool::parse("npm:azul-sync@latest").is_ok());
    }
}
