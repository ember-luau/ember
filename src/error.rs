use crate::project::manifest::Environment;
use std::path::PathBuf;
use thiserror::Error;

/// "1 package" / "3 packages" for the workspace publish error.
fn ui_plural_packages(count: usize) -> String {
    format!("{count} package{}", if count == 1 { "" } else { "s" })
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("An ember.toml manifest already exists in this directory")]
    ManifestExists,

    #[error("Could not determine your home directory")]
    NoHomeDir,

    #[error("embr is not installed ({} does not exist)", .0.display())]
    NotInstalled(PathBuf),

    #[error("No releases have been published for {0} yet")]
    NoReleases(String),

    #[error("Release {1} for repository {0} doesn't exist")]
    NoSuchRelease(String, String),

    #[error("Release v{version} has no asset named {asset} for this platform")]
    MissingAsset {
        version: semver::Version,
        asset: String,
    },

    #[error("The login failed: {0}")]
    AuthFailed(String),

    /** the registry refused a publish. `message` is the human-readable
    `error` field from the API's response body, like a bad token, a scope
    owned by someone else, or a version that already exists. */
    #[error("Publishing failed: {message}")]
    PublishFailed { status: u16, message: String },

    /// same shape as `PublishFailed`, from an owner's call: a yank or a deprecation.
    #[error("The registry refused the {action}: {message}")]
    OwnerActionFailed {
        action: &'static str,
        status: u16,
        message: String,
    },

    /// the registry API answered 401 to the Ember token.
    #[error(
        "The Ember token is invalid, expired or revoked; run `embr auth login` or set EMBER_TOKEN"
    )]
    TokenRejected,

    /// a token with a character that no HTTP header holds. the token is not in the message.
    #[error(
        "{0} holds a character that no token has, such as a space or a line break; set it again, or run `embr auth login`"
    )]
    TokenMalformed(&'static str),

    /** a publish in GitHub Actions with no Ember token and no OIDC token.
    the browser login would wait for an approval that never comes. */
    #[error(
        "This GitHub Actions job has no Ember token; set EMBER_TOKEN, or give the job `permissions: id-token: write` and add a trusted publisher on the Manage tab of the package page"
    )]
    NoTokenInActions,

    /** the registry API answered 404 for a package that the git index does
    not hold. the hint shows when embr sent no token. */
    #[error("Package {name} was not found{}", if *.signed_in { "" } else {
        ". If it is private, sign in with `embr auth login`. If it is unlisted, add its link with `embr add '<link>'`"
    })]
    HiddenNotFound { name: String, signed_in: bool },

    /// any other refusal from the registry API, a 403 included.
    #[error("The registry refused the request: {message}")]
    RegistryRefused { status: u16, message: String },

    #[error("The link has no valid key; a package link ends in #k= and 32 hex characters")]
    LinkInvalid,

    #[error("'{0}' is not a version to yank; write it as scope/name@version")]
    YankSpec(String),

    #[error("{0}")]
    DeprecateArgs(&'static str),

    /// `embr notices --deny` found an item of a kind that it names.
    #[error("{0}")]
    NoticesDenied(String),

    /// a bad flag combination for `embr init`, or an answer it cannot guess
    #[error("{0}")]
    InitArgs(String),

    /// a template that embr cannot save, find, or unpack
    #[error("{0}")]
    Template(String),

    /// a preset that embr cannot save, find, or apply
    #[error("{0}")]
    Preset(String),

    /// Ember has no template or preset of this name. `kind` is "template" or "preset".
    #[error("No {kind} named {name} is on Ember")]
    EmberListingMissing { kind: &'static str, name: String },

    #[error("No GitHub token found; log in with `gh auth login`, or set GH_TOKEN or GITHUB_TOKEN")]
    GithubTokenMissing,

    #[error("GitHub refused the request ({status}): {message}")]
    GithubRefused { status: u16, message: String },

    #[error(
        "Package archive is {size_mb:.1} MB; the registry accepts at most {limit_mb} MB. Trim it with `includes`/`excludes` under [target]"
    )]
    PublishTooLarge { size_mb: f64, limit_mb: u64 },

    /// the registry refuses XML models; the same words as its 400, so
    /// `--dry-run` and `--local` say it too
    #[error(
        "{0}: XML models (.rbxmx) are not accepted. Open the model in Roblox Studio and save it again as a binary .rbxm file"
    )]
    XmlModel(String),

    #[error("`{program} build` runs before publish, and {reason}")]
    LanguageBuild {
        program: &'static str,
        reason: String,
    },

    #[error("`main` must name the Luau file that `{program} build` writes, and {detail}")]
    MainNotBuilt {
        program: &'static str,
        detail: String,
    },

    #[error("This {project} takes {takes}; {package} is {what}")]
    NotAllowed {
        project: String,
        takes: String,
        package: String,
        what: String,
    },

    #[error("[package] logo {0}")]
    LogoInvalid(String),

    #[error(
        "Tool shims are copies of embr, and embr is not at {}; install embr, then run this again",
        .0.display()
    )]
    EmbrMissing(PathBuf),

    #[error("Index {0} does not accept publishes (its config.toml has no github_oauth_id)")]
    PublishNotSupported(String),

    #[error("No workspace member is named '{0}'")]
    NoWorkspaceMember(String),

    #[error(
        "'{0}' is a workspace dependency, but this project is not part of a workspace (no ancestor ember.toml lists it under [target] workspace)"
    )]
    NotInWorkspace(String),

    #[error("Workspace member {} has no ember.toml", .0.display())]
    WorkspaceMemberMissingManifest(PathBuf),

    #[error(
        "'{0}' sets workspace = true, but no workspace root lists this project under [target] workspace"
    )]
    InheritOutsideWorkspace(String),

    #[error(
        "'{field}' sets workspace = true, but the ember.toml of the workspace root has no '{from}'"
    )]
    InheritMissing { field: String, from: String },

    #[error(
        "'{field}' sets workspace = true, so it cannot also set '{key}'; only a dependency can add 'target', 'entry', 'optional', 'features' or 'default-features'"
    )]
    InheritExtraKey { field: String, key: String },

    #[error(
        "No local package is named '{0}'; run `embr publish --local` in the folder of that package first"
    )]
    LocalPackageMissing(String),

    #[error(
        "Several local packages are named '{name}': {}; run `embr add <scope>/{name} --index local`",
        .found.join(", ")
    )]
    LocalPackageAmbiguous { name: String, found: Vec<String> },

    #[error("Invalid workspace glob '{glob}': {reason}")]
    WorkspaceGlobInvalid { glob: String, reason: String },

    #[error("Publishing failed for {}: {}", ui_plural_packages(.0.len()), .0.join(", "))]
    WorkspacePublishFailed(Vec<String>),

    #[error("Publishing failed for {} target{}: {}", .0.len(), if .0.len() == 1 { "" } else { "s" }, .0.join(", "))]
    TargetPublishFailed(Vec<String>),

    /// a mirror cannot take the package, or refused a call, see [`crate::registry::mirror`].
    #[error("Cannot mirror to {registry}: {reason}")]
    Mirror { registry: String, reason: String },

    /// Ember has the version, and these mirror uploads failed. `again` is the command that sends them again.
    #[error(
        "The mirror publish failed for {}. Ember has the version; run `{again}` to send it to the mirrors again",
        .failed.join(", ")
    )]
    MirrorFailed { failed: Vec<String>, again: String },

    #[error("No target has the ID '{id}'; the targets in ember.toml are {valid}")]
    UnknownTarget { id: String, valid: String },

    #[error("Invalid [patches] key '{key}': {reason}")]
    PatchKeyInvalid { key: String, reason: String },

    #[error(
        "Patch path '{path}' for {key} must be a relative path inside the project (patches travel with the repo)"
    )]
    PatchPathInvalid { key: String, path: String },

    #[error(
        "Patch file {path} for {key} is missing; re-run `embr patch` and commit it, or remove the [patches] entry"
    )]
    PatchFileMissing { key: String, path: String },

    #[error(
        "Patch for {name}@{version} does not apply: {reason}. Re-run `embr patch {name}` and commit an updated patch, or remove the [patches] entry"
    )]
    PatchDrift {
        name: String,
        version: String,
        reason: String,
    },

    #[error(
        "{name}@{version} resolved to more than one target in this install ({first}, {second}); patching multi-target packages isn't supported"
    )]
    PatchMultiTarget {
        name: String,
        version: String,
        first: String,
        second: String,
    },

    #[error("Patch {patch} failed to apply to {name}: {stderr}")]
    PatchApplyFailed {
        name: String,
        patch: String,
        stderr: String,
    },

    #[error(
        "Patch {path} recorded in ember.lock for {name} {reason}; run `embr install` without --locked to re-lock it"
    )]
    PatchLockInvalid {
        name: String,
        path: String,
        reason: &'static str,
    },

    #[error(
        "A working copy for {key} already exists at {path}; pass --force to start over from the published bytes"
    )]
    PatchCopyExists { key: String, path: String },

    #[error("No patch working copy for '{0}' under .ember-patch/; run `embr patch {0}` first")]
    PatchCopyMissing(String),

    #[error("'{spec}' matches more than one {what} ({matches}); add @version to pick one")]
    PatchAmbiguous {
        spec: String,
        what: &'static str,
        matches: String,
    },

    #[error(
        "Patching needs git on PATH (it diffs and applies the patch files); install git and retry"
    )]
    GitMissing,

    #[error("Invalid spec '{spec}': {reason}")]
    PatchSpecInvalid { spec: String, reason: String },

    #[error("Git {action} failed: {stderr}")]
    PatchGitFailed {
        action: &'static str,
        stderr: String,
    },

    #[error("No ember.toml manifest found in the current directory")]
    ManifestMissing,

    #[error("No tool exists with name '{0}'")]
    ToolMissing(String),

    #[error(
        "Invalid tool spec '{0}': expected 'owner/repo@version', 'ember:scope/name@version' or 'npm:package@version'"
    )]
    InvalidToolSpec(String),

    #[error(
        "'{0}' is not a tool shorthand that embr knows; use 'owner/repo', 'ember:scope/name' or 'npm:package', and --version for a version"
    )]
    UnknownToolShorthand(String),

    #[error("No tool named {0} is on Ember")]
    EmberToolMissing(String),

    /// a tool on Ember without the `cli` tag. its page has the downloads.
    #[error("'{0}' is not a command-line tool; see https://emberpm.dev/tool/{0}")]
    NotCliTool(String),

    /// a downloaded tool asset whose SHA-256 is not the one that Ember lists.
    #[error(
        "The asset {asset} of {tool} does not match its sha256\n  expected sha256 {expected}\n  received sha256 {received}\nembr did not store it"
    )]
    ToolAssetMismatch {
        tool: String,
        asset: String,
        expected: String,
        received: String,
    },

    /** a tool's release asset does not have the SHA-256 that ember.lock
    records for it. the release was changed after the lock was written. */
    #[error(
        "The asset {asset} of {tool} does not match the sha256 in ember.lock\n  expected sha256 {expected}\n  received sha256 {received}\nembr did not store it. The release changed after ember.lock recorded it. If the publisher replaced it on purpose, run `embr install --refresh` to record the new one"
    )]
    ToolLockMismatch {
        tool: String,
        asset: String,
        expected: String,
        received: String,
    },

    /// the download of an embr release does not have the SHA-256 that GitHub lists for it.
    #[error(
        "The download of {asset} does not match the sha256 that GitHub lists for it\n  expected sha256 {expected}\n  received sha256 {received}\nembr did not install it"
    )]
    UpdateMismatch {
        asset: String,
        expected: String,
        received: String,
    },

    /// tool.toml, or a file of `embr tool publish`, breaks a rule of the Ember API.
    #[error("{0}")]
    ToolPublishInvalid(String),

    /// the tool.toml in a release names its binaries in a way embr cannot install.
    #[error("The tool.toml in the release of {tool} is not valid: {reason}")]
    ToolFileInvalid { tool: String, reason: String },

    #[error("No release asset of {tool}@{version} matches this platform")]
    NoMatchingAsset { tool: String, version: String },

    #[error("No executable found in the downloaded release of {0}")]
    NoExecutableInAsset(String),

    #[error(
        "Release asset {asset} is {format} compressed, which embr can't unpack; ask the tool's authors for a .zip, .tar.gz or .tar.xz build"
    )]
    AssetCompression { asset: String, format: &'static str },

    #[error("Could not decompress the {format} release asset {asset}: {reason}")]
    AssetUnpackFailed {
        asset: String,
        format: &'static str,
        reason: String,
    },

    #[error(
        "Tool '{0}' is not managed in this directory; run `embr tool add {0}` here or add it globally with --global"
    )]
    ToolNotManaged(String),

    #[error("Tool '{0}' is not installed; run `embr install` to install it")]
    ToolNotInstalled(String),

    #[error("Node.js is not on PATH; npm tools need it, install it from nodejs.org")]
    NodeMissing,

    #[error("{tool} needs Node.js {required}, but node is {found}; update it from nodejs.org")]
    NodeTooOld {
        tool: String,
        found: String,
        required: String,
    },

    #[error("npm could not get {spec}: {output}")]
    NpmFailed { spec: String, output: String },

    #[error("The npm package {0} has no command to run")]
    NpmNoBin(String),

    #[error("Alias '{0}' is reserved for embr itself and can't name a tool")]
    ReservedToolAlias(String),

    #[error(
        "Alias '{0}' can't name a tool: it has to be a plain file name, without '/', '\\' or ':'"
    )]
    InvalidToolAlias(String),

    #[error(
        "Could not write the tool shim {}: {source}. If a program started through it is still running, close it and run the install again",
        .path.display()
    )]
    ShimWrite {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("Invalid spec '{0}': expected a name or 'owner/repo', optionally with '@version'")]
    ExecuteSpecInvalid(String),

    #[error(
        "'{alias}' is pinned to {pinned} here; drop '@{requested}' to run the pin, or use the full owner/repo form for another version"
    )]
    ExecutePinConflict {
        alias: String,
        pinned: String,
        requested: String,
    },

    #[error(
        "'{0}' is not a pinned tool alias or a known shorthand; use the full 'owner/repo' GitHub name"
    )]
    ExecuteUnknownName(String),

    #[error("Invalid package name '{0}': expected 'scope/name' (lowercase)")]
    InvalidPackageName(String),

    #[error(
        "Package name '{0}' can't name a folder: it holds a path separator, a control character or a name that Windows reserves"
    )]
    PackageFolderInvalid(String),

    #[error("Package {name} was not found in index {index}")]
    PackageNotFound { name: String, index: String },

    #[error("No version of {name} matches requirement '{req}'")]
    NoMatchingVersion { name: String, req: String },

    #[error("'{channel}' is not a channel name: {reason}")]
    ChannelInvalid {
        channel: String,
        reason: &'static str,
    },

    #[error("{name} has no channel '{channel}'; {known}")]
    ChannelMissing {
        name: String,
        channel: String,
        /// the channels that the package has, as a clause.
        known: String,
    },

    #[error(
        "The channel '{channel}' of {name} names {version}, which the requirement '{req}' does not take; change `version` or leave it out"
    )]
    ChannelMismatch {
        name: String,
        channel: String,
        version: String,
        req: String,
    },

    #[error(
        "Dependency {name} has a `channel`, and the index {index} has no channels: only the ember index and the local registry have them. Give a version requirement"
    )]
    ChannelIndex { name: String, index: String },

    #[error(
        "Dependency '{alias}' uses the channel '{channel}': a published package cannot depend on a channel; give a version requirement"
    )]
    PublishChannelDependency { alias: String, channel: String },

    #[error("{0}")]
    NotesInvalid(String),

    #[error(
        "{package} is published, but its release notes did not upload: {reason}. Send them again with `embr notes {package} {file}`"
    )]
    NotesNotSent {
        package: String,
        file: String,
        reason: String,
    },

    #[error("Index '{0}' is not defined under [indices] in ember.toml")]
    UnknownIndex(String),

    #[error(
        "'{0}' names no index; use ember, local, wally, pesde, forest, a key under [indices], or a URL"
    )]
    IndexName(String),

    #[error("No login is stored; run `embr auth login`")]
    NotLoggedIn,

    #[error("Unsupported environment '{0}'")]
    UnsupportedEnvironment(String),

    #[error(
        "Could not determine the environment of {0}; set `environment` under [target] in ember.toml"
    )]
    UnknownPackageEnvironment(String),

    /** two requirements on one package that can't both hold. `first_by` and
    `second_by` name who asked, since the requirement text alone leaves the
    user grepping for which dependency dragged in the version they never
    wrote -- the usual case being one package published to two registries
    under two names. */
    #[error(
        "Dependency conflict in the {context} tree: {name} is required as '{first}' by {first_by} and as '{second}' by {second_by}"
    )]
    DependencyConflict {
        name: String,
        context: Environment,
        first: String,
        first_by: String,
        second: String,
        second_by: String,
    },

    #[error(
        "Dependency conflict in the {context} tree: {name} is required as '{req}' by {required_by}, but the workspace member on disk is {version}; a workspace member always shadows the published copy"
    )]
    WorkspaceMemberConflict {
        name: String,
        context: Environment,
        version: String,
        req: String,
        required_by: String,
    },

    #[error(
        "Invalid target '{target}' for dependency '{alias}': use an environment name, such as 'roblox', 'roblox_server', or 'lune'"
    )]
    DependencyTargetInvalid { alias: String, target: String },

    #[error(
        "--strict-peers fails the install: {0} peer {what} not met. The warnings above say which",
        what = if *.0 == 1 { "dependency is" } else { "dependencies are" }
    )]
    PeersUnmet(usize),

    #[error("'{alias}' is in [dependencies] and in [{table}]; an alias goes in one of the two")]
    AliasInBothTables { alias: String, table: &'static str },

    #[error("{flag} names one package, and this `embr add` names several; add that package alone")]
    AddOneOnly { flag: &'static str },

    #[error("'{0}' gives a version and so does --version; give one of the two")]
    AddVersionTwice(String),

    #[error(
        "{first} and {second} both get the key '{alias}'; pass --scoped to key each by its full name"
    )]
    AddAliasTwice {
        alias: String,
        first: String,
        second: String,
    },

    #[error("Scope '{scope}' has no packages on {index}")]
    ScopeEmpty { scope: String, index: String },

    #[error(
        "`embr add {0}/` adds a whole scope and asks first; no terminal can answer, so pass --yes"
    )]
    AddNeedsYes(String),

    /// each failure of an `embr add` that names several packages.
    #[error("{} packages failed, and ember.toml is unchanged:{}", .0.len(), .0.iter().map(|error| format!("\n  - {error}")).collect::<String>())]
    AddFailed(Vec<Error>),

    #[error("Invalid features in ember.toml: {0}")]
    FeaturesInvalid(String),

    #[error("Invalid highlight rules in ember.toml: {0}")]
    HighlightInvalid(String),

    /// a dependent asks a package for a feature that its [features] does not have.
    #[error("{package} has no feature '{feature}', which {by} asks for; {known}")]
    FeatureUnknown {
        package: String,
        feature: String,
        by: String,
        known: String,
    },

    /// `embr remove` got a name that no dependency alias or package name matches.
    #[error("No dependency in ember.toml is named '{name}'; {known}")]
    DependencyMissing { name: String, known: String },

    /** what `embr tree` and `embr why` read is not on disk, or it does not
    match ember.toml. both read what install wrote, so an install fixes it. */
    #[error("{0}; run `embr install` first")]
    NotInstalledYet(String),

    #[error("No installed package is named '{0}', and no dependency has that alias")]
    NotADependency(String),

    #[error(
        "No [package] table in ember.toml; publishing needs one with a name and version (run `embr init` and choose 'package', or add it by hand)"
    )]
    PackageMissing,

    #[error(
        "[config] points {first}-packages-out and {second}-packages-out at the same folder ({path}); environment roots must stay distinct"
    )]
    PackagesOutCollision {
        first: Environment,
        second: Environment,
        path: String,
    },

    #[error(
        "Dependency key '{0}' can't name a link file; use a plain name, or the package's lowercase scope/name"
    )]
    LinkAliasInvalid(String),

    #[error(
        "Dependency keys '{plain}' and '{scoped}' collide in the {context} tree: '{plain}.luau' and the '{plain}' scope folder share a name; rename one of them"
    )]
    LinkScopeCollision {
        plain: String,
        scoped: String,
        context: Environment,
    },

    #[error("Failed to fetch index {url}: {reason}")]
    IndexFetch { url: String, reason: String },

    #[error(
        "The host of index {url} failed {attempts} times with a server error or a stalled transfer ({reason}); it may be down, so try again later"
    )]
    IndexUnavailable {
        url: String,
        attempts: u32,
        reason: String,
    },

    #[error("Failed to fetch the git dependency {url}: {reason}")]
    GitFetch { url: String, reason: String },

    #[error("The git dependency {url} has no {reference}")]
    GitReferenceMissing { url: String, reference: String },

    #[error("The git dependency {url} has no ember.toml at commit {commit}")]
    GitManifestMissing { url: String, commit: String },

    #[error(
        "Dependency '{0}' of a git package is a path dependency; a git package cannot name a folder"
    )]
    GitPathDependency(String),

    #[error("Dependency '{alias}' points at {path}, which has no ember.toml")]
    PathDependencyMissing { alias: String, path: String },

    #[error(
        "Dependency '{alias}' names no package: {at} has no [package] name, so add `name = \"scope/name\"` to the entry"
    )]
    LocalNameMissing { alias: String, at: String },

    #[error("Dependency '{alias}' names {named}, but {at} is {own}")]
    LocalNameMismatch {
        alias: String,
        named: String,
        at: String,
        own: String,
    },

    /** one package from two places in one environment root, such as a
    path and the registry. install keeps one copy of a package there. */
    #[error(
        "{name} comes from two sources in the {context} tree: {first} (from {first_by}) and {second} (from {second_by}); use one of them"
    )]
    SourceConflict {
        name: String,
        context: Environment,
        first: String,
        first_by: String,
        second: String,
        second_by: String,
    },

    #[error(
        "Dependency '{alias}' is a {kind} dependency without a registry `version`, so a project that installs this package cannot get it. Add `version` to the entry: publish then writes the registry part (`name`, `version`, `index`) in place of the {kind}, as Cargo does"
    )]
    PublishLocalDependency { alias: String, kind: &'static str },

    #[error(
        "Dependency '{alias}' names the index '{index}', which is not in [indices] and is not ember, wally, pesde or forest; add it with `embr index add {index} <url>`"
    )]
    PublishUnknownIndex { alias: String, index: String },

    #[error(
        "Dependency '{alias}' is in the local registry, which a project that installs this package cannot reach; publish that package first, or use `embr publish --local`"
    )]
    PublishLocalIndex { alias: String },

    #[error("ember.lock is missing; run `embr install` without --locked to create it")]
    LockfileMissing,

    #[error(
        "ember.lock is version {0}, from before self-contained environment roots; run `embr install` once without --locked to regenerate it"
    )]
    LockfileOutdated(u32),

    #[error(
        "ember.lock is version {0}, which a newer embr wrote and this embr cannot read; update embr with `embr self update`"
    )]
    LockfileNewer(i64),

    /// ember.lock holds a value that embr never writes there.
    #[error(
        "ember.lock {0}; run `embr install` without --locked to write it again, and check who changed it"
    )]
    LockfileInvalid(String),

    /** `--locked`, and ember.toml asks for other packages than the ones
    ember.lock was written for. */
    #[error(
        "ember.toml asks for other dependencies than the ones ember.lock was written for, so --locked installs nothing; run `embr install` without --locked and commit ember.lock"
    )]
    LockfileDrift,

    /// `--offline`, and embr needs something that is not on this computer.
    #[error("{0}; --offline lets embr download nothing")]
    Offline(String),

    /** `--offline`, and the install needs these downloads. the list is
    whole, and the install has changed no file. */
    #[error(
        "embr is offline (--offline), and {} not in a cache:{}\nembr changed no file. Run the command again with a network connection",
        if .0.len() == 1 { "this is" } else { "these are" },
        .0.iter().map(|item| format!("\n  {item}")).collect::<String>()
    )]
    OfflineMissing(Vec<String>),

    /// `embr update` got a name that no package of ember.lock has.
    #[error(
        "ember.lock has no package '{0}'; name a package as scope/name or by its alias in ember.toml, or run `embr update` with no name"
    )]
    UpdateUnknown(String),

    /// `embr check`: ember.lock is not the lock of this ember.toml.
    #[error("{0}")]
    LockMismatch(String),

    /// a command must ask a question, and stdin is no terminal or `CI` is set.
    #[error("{0}, and no terminal can answer; {1}")]
    NoTerminal(&'static str, &'static str),

    /** a downloaded archive does not have the SHA-256 that its index entry
    or ember.lock records. embr did not extract or cache it. */
    #[error(
        "The archive of {name}@{version} does not match {}\n  expected sha256 {expected}\n  received sha256 {received}\n  from {url}\nembr deleted the download. {}",
        if *.in_lock { "ember.lock" } else { "its index entry" },
        if *.in_lock {
            format!("If the package owner changed the archive on purpose, run `embr install --update {name}` to lock the new hash")
        } else {
            "The archive changed after it was published. Do not use it, and tell the package owner".to_string()
        }
    )]
    IntegrityMismatch {
        name: String,
        version: String,
        url: String,
        expected: String,
        received: String,
        /// the expected hash comes from ember.lock, not from the index entry
        in_lock: bool,
    },

    /** the index entry and ember.lock record different SHA-256 hashes for
    one version. a published version does not change, so this is an error,
    not an update. */
    #[error(
        "The archive hash of {name}@{version} changed\n  ember.lock records sha256 {locked}\n  the index entry records sha256 {entry}\n  for {url}\nA published version must not change. If the change is deliberate, run `embr install --update {name}` to lock the new hash"
    )]
    IntegrityChanged {
        name: String,
        version: String,
        url: String,
        locked: String,
        entry: String,
    },

    /// an index entry has a `sha256` that is not 64 lowercase hex characters.
    #[error(
        "The index entry of {name}@{version} has a bad sha256 '{value}'; it must be 64 lowercase hex characters"
    )]
    IntegrityInvalid {
        name: String,
        version: String,
        value: String,
    },

    #[error("Invalid ember.toml: {0}")]
    ManifestInvalid(String),

    #[error("Could not migrate {file}: {reason}")]
    Migrate { file: String, reason: String },

    #[error("No script named '{0}' under [scripts] in ember.toml")]
    ScriptMissing(String),

    #[error("Script '{0}' in ember.toml is an empty list; give it at least one command to run")]
    ScriptEmpty(String),

    /** a `pre<event>`/`post<event>` script exited non-zero. only hooks land
    here. a script named on the command line exits with its own code and no
    message of ours, since the user already knows which one they ran. */
    #[error("Script '{hook}' failed with exit code {code}")]
    HookFailed { hook: String, code: i32 },

    #[error("No script named '{0}' under [scripts] in the global manifest, ~/.ember/tools.toml")]
    GlobalScriptMissing(String),

    #[error(
        "Script '{0}' in the global manifest is an empty list; give it at least one command to run"
    )]
    GlobalScriptEmpty(String),

    #[error("`{command}` exited with code {code}; set VISUAL or EDITOR to the editor you use")]
    EditorFailed { command: String, code: i32 },

    #[error(
        "[overrides] key '{0}' must be a dot-separated path like 'parent.child' (commas separate multiple paths)"
    )]
    OverrideBadPath(String),

    #[error("Override '{path}' points at '{alias}', which is not under [dependencies]")]
    OverrideAliasMissing { path: String, alias: String },

    #[error("Two [overrides] keys both cover the path '{0}'")]
    OverrideDuplicatePath(String),

    #[error("No [studio] table in ember.toml; run `embr studio init` to create one")]
    StudioMissing,

    #[error(
        "A [studio] table already exists in ember.toml; edit it there, or remove it and re-run `embr studio init`"
    )]
    StudioExists,

    #[error(
        "[studio] in ember.toml sets both `file` and `universe`/`place`; remove one of the two"
    )]
    StudioConflict,

    #[error(
        "[studio] in ember.toml sets `{has}` but not `{needs}`; opening a published place needs both IDs"
    )]
    StudioIncomplete {
        has: &'static str,
        needs: &'static str,
    },

    #[error("[studio] in ember.toml is empty; run `embr studio init` to fill it in")]
    StudioUnconfigured,

    #[error("`{0}` under [studio] in ember.toml must be a non-zero ID")]
    StudioInvalidId(&'static str),

    #[error(
        "Unknown key `{0}` under [studio] in ember.toml; expected `universe`, `place`, `file`, `sync`, `sync-dir`, `roblox-packages`, or `server-packages`"
    )]
    StudioUnknownKey(String),

    #[error(
        "`embr studio push` is for Azul projects; set `sync = \"azul\"` under [studio] in ember.toml"
    )]
    StudioNotAzul,

    #[error(
        "`{key}` under [studio] in ember.toml is \"{value}\", which is not a Studio path such as ReplicatedStorage.Packages"
    )]
    StudioPathInvalid { key: &'static str, value: String },

    #[error(
        "Azul is not installed; pin it with `embr tool add npm:azul-sync` and run `embr install`, or run `npm install -g azul-sync`"
    )]
    AzulMissing,

    #[error(
        "Azul's live sync uses its port, so `azul push` cannot start; stop `azul`, run `embr studio push`, then start `azul` again"
    )]
    AzulDaemonRunning,

    #[error("Azul could not push {folder}:\n{output}")]
    AzulPushFailed { folder: String, output: String },

    #[error(
        "`file` under [studio] in ember.toml is empty; point it at a .rbxl or .rbxlx place file"
    )]
    StudioEmptyFile,

    #[error("Place file {0} does not exist")]
    StudioFileMissing(String),

    #[error("Place file {0} is not a .rbxl or .rbxlx file")]
    StudioFileNotAPlace(String),

    #[error("Place file {0} is a folder, not a file")]
    StudioFileIsFolder(String),

    #[error("Roblox Studio doesn't appear to be installed: {0}")]
    StudioNotInstalled(String),

    #[error("Could not launch Roblox Studio: {0}")]
    StudioLaunch(String),

    #[error("VS Code was not found ({0} were checked under the standard user config folders)")]
    VscodeNotFound(String),

    #[error("Could not update {}: {reason}", .path.display())]
    VscodeSettings { path: PathBuf, reason: String },

    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error(transparent)]
    TomlDeserialize(#[from] toml::de::Error),

    #[error(transparent)]
    TomlEdit(#[from] toml_edit::TomlError),

    #[error(transparent)]
    Json(#[from] serde_json::Error),

    #[error(transparent)]
    Zip(#[from] zip::result::ZipError),

    #[error(transparent)]
    Prompt(#[from] inquire::InquireError),

    #[error(transparent)]
    TomlSerialize(#[from] toml::ser::Error),

    #[error(transparent)]
    Semver(#[from] semver::Error),

    #[error(transparent)]
    Http(#[from] crate::net::http::error::HttpError),
}

impl Error {
    /** The status embr should exit with. 1 for a failure embr itself
    decided. 3 for an ember.lock that is not the lock of this ember.toml,
    and 4 for a download that `--offline` or a missing network stopped, so a
    CI job can tell those from a broken project. a hook failure forwards the
    child's own code, so a `preinstall` that exits 3 makes `embr install`
    exit 3 and CI reads the real reason rather than a flattened "something
    went wrong". 2 is a usage error, which clap reports before this. */
    pub fn exit_code(&self) -> i32 {
        use crate::net::http::error::HttpError;
        match self {
            Error::HookFailed { code, .. } if *code != 0 => *code,
            Error::LockfileDrift | Error::LockMismatch(_) => 3,
            Error::Offline(_)
            | Error::OfflineMissing(_)
            | Error::Http(HttpError::Offline { .. }) => 4,
            // no name lookup and no connection: the request never left this computer
            Error::Http(HttpError::Request(error))
                if matches!(
                    error.kind(),
                    ureq::ErrorKind::Dns | ureq::ErrorKind::ConnectionFailed
                ) =>
            {
                4
            }
            // git says this when the clone or the pull of an index finds no network
            Error::IndexFetch { reason, .. } if reason.contains("Could not resolve host") => 4,
            _ => 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Error;

    #[test]
    fn exit_codes_tell_a_lock_and_the_network_from_a_plain_failure() {
        let hook = |code| Error::HookFailed {
            hook: "preinstall".to_string(),
            code,
        };
        assert_eq!(Error::LockfileMissing.exit_code(), 1);
        assert_eq!(Error::LockfileDrift.exit_code(), 3);
        assert_eq!(Error::LockMismatch(String::new()).exit_code(), 3);
        assert_eq!(Error::Offline(String::new()).exit_code(), 4);
        assert_eq!(Error::OfflineMissing(Vec::new()).exit_code(), 4);
        // a hook keeps its own code, also one that embr uses
        assert_eq!(hook(3).exit_code(), 3);
        assert_eq!(hook(7).exit_code(), 7);
    }
}
