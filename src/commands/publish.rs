use crate::error::Error;
use crate::net::{auth, mirror as mirror_net, provenance, registry};
use crate::project::hooks::{self, Lifecycle};
use crate::project::manifest::{
    DEFAULT_INDEX_NAME, DEFAULT_INDEX_URL, Dependency, Manifest, Target, check_channel, highlight,
    is_github_username, manifest_in, split_package_name, workspace_version_req,
};
use crate::project::package;
use crate::project::workspace::{self, Workspace};
use crate::registry::index::git::Reference;
use crate::registry::{local, mirror, pack};
use crate::ui;
use clap::Args;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Args, Debug)]
pub struct PublishArgs {
    /// Show what would be published without uploading anything
    #[arg(long)]
    pub dry_run: bool,
    /// Publish only this target, such as `roblox` or `roblox-alloy`; repeat it for more
    #[arg(long = "target", value_name = "ID")]
    pub targets: Vec<String>,
    /// Publish to the local registry in ~/.ember/local, with no login and no upload
    #[arg(long)]
    pub local: bool,
    /// Publish a prerelease to this channel, such as `beta`. embr picks the version: <version>-<channel>.<n>
    #[arg(long, value_name = "NAME")]
    pub channel: Option<String>,
    /// Markdown file with the release notes of the version
    #[arg(long, value_name = "FILE", conflicts_with = "local")]
    pub notes: Option<PathBuf>,
    /// Print what was published as one JSON document on stdout
    #[arg(long)]
    pub json: bool,
    /// Send nothing to the registries under [mirrors]
    #[arg(long, conflicts_with = "mirrors_only")]
    pub no_mirrors: bool,
    /// Send the version to the registries under [mirrors] only; Ember has it already. With --channel, the newest version of that channel
    #[arg(long, conflicts_with_all = ["local", "notes"])]
    pub mirrors_only: bool,
}

pub fn run(args: PublishArgs) -> Result<(), Error> {
    ui::json_or_text(args.json, || {
        let mut published = Vec::new();
        publish(&args, &mut published)?;
        Ok(serde_json::json!({
            "version": ui::JSON_VERSION,
            "dry_run": args.dry_run,
            "local": args.local,
            "published": published,
        }))
    })
}

/// `published` gets one entry for each archive that went out, or that a dry run packed.
fn publish(args: &PublishArgs, published: &mut Vec<serde_json::Value>) -> Result<(), Error> {
    let manifest = Manifest::load()?;
    /* both fail here, before a hook runs or an archive goes out. a notes
    file that fails after the upload leaves a version without notes */
    if let Some(channel) = &args.channel {
        check_channel(channel)?;
    }
    let notes = args.notes.as_deref().map(super::notes::read).transpose()?;
    let notes = notes.as_deref();

    /* read off the manifest before publish_project consumes it. `prepublish`
    is the hook for building whatever ships, so it runs before the archive is
    packed -- including on --dry-run, since the point of a dry run is to see
    the archive a real publish would produce */
    let lifecycle = Lifecycle::of(&manifest, hooks::PUBLISH);
    lifecycle.before()?;

    /* provenance. in a GitHub Actions job with id-token permissions this
    fetches an OIDC token the registry can verify the build from. anywhere
    else, or on any failure, it's just None and nothing changes. fetched
    once so a workspace publish doesn't re-request per member */
    let oidc_token = if args.dry_run || args.local {
        None
    } else {
        provenance::actions_token()
    };
    let oidc_token = oidc_token.as_deref();

    if manifest.workspace_members().is_empty() {
        publish_project(manifest, args, notes, oidc_token, published, false)?;
        return lifecycle.after();
    }

    /* a workspace root publishes the whole workspace in pesde's order,
    root first, then every member. one package failing doesn't stop the
    rest, the command fails at the end instead */
    let workspace = Workspace::open(Path::new("."))?;
    let mut failed = Vec::new();

    let root_name = manifest.name().unwrap_or("the workspace root").to_string();
    if let Err(error) = publish_project(manifest, args, notes, oidc_token, published, true) {
        ui::print_error(&format!("{root_name}: {error}"));
        failed.push(root_name);
    }

    for member in &workspace.members {
        if member.dir == workspace.root {
            continue;
        }
        let name = member.label();
        let result = workspace::in_dir(&member.dir, || {
            let manifest = Manifest::load()?;
            let lifecycle = Lifecycle::of(&manifest, hooks::PUBLISH);
            lifecycle.before()?;
            publish_project(manifest, args, notes, oidc_token, published, true)?;
            lifecycle.after()
        });
        if let Err(error) = result {
            ui::print_error(&format!("{name}: {error}"));
            failed.push(name);
        }
    }

    if !failed.is_empty() {
        return Err(Error::WorkspacePublishFailed(failed));
    }

    // the root's `postpublish` waits for the whole workspace to be out
    lifecycle.after()
}

/** publishes the project in the current directory, one archive for each
target that `selected` names, or for each target when it names none.
private packages and main-less workspace roots say so and skip instead of
failing. that's how a container root stays unpublished while its members
go out. `notes` is the text of the `--notes` file. `in_workspace` says that
the run publishes a whole workspace, and this project is one part of it. */
fn publish_project(
    mut manifest: Manifest,
    args: &PublishArgs,
    notes: Option<&str>,
    oidc_token: Option<&str>,
    published: &mut Vec<serde_json::Value>,
    in_workspace: bool,
) -> Result<(), Error> {
    /* the one command that needs a [package] table: it is the registry
    metadata, and nothing else in embr reads it. a workspace root without one
    is the same pure container as a private or main-less root, so it steps
    aside for its members rather than failing the whole publish */
    let Some(package) = &manifest.package else {
        if !manifest.workspace_members().is_empty() {
            println!("Skipping the workspace root: it declares no [package]");
            return Ok(());
        }
        return Err(Error::PackageMissing);
    };

    if package.private {
        println!(
            "Skipping {}: package is private, refusing to publish",
            package.name
        );
        return Ok(());
    }
    /* a workspace root needs no `main`, without one it's a pure container
    and only its members go out */
    let has_main = manifest
        .targets()
        .iter()
        .any(|target| target.main.is_some());
    if !manifest.workspace_members().is_empty() && !has_main {
        println!("Skipping {}: workspace root without a main", package.name);
        return Ok(());
    }

    /* a `--mirrors-only` run has nothing to send for a package with no
    mirror on. a workspace holds such members beside the mirrored ones, so
    there it is a skip. for one package it is a mistake */
    if args.mirrors_only && manifest.mirrors.values().all(|mirror| !mirror.is_on()) {
        if in_workspace {
            println!(
                "Skipping {}: no mirror is on in its ember.toml",
                package.name
            );
            return Ok(());
        }
        return Err(Error::Mirror {
            registry: "another registry".to_string(),
            reason: match manifest.mirrors.is_empty() {
                true => format!("{} has no [mirrors] table in ember.toml", package.name),
                false => format!(
                    "each entry under [mirrors] of {} is `false`, so no mirror is on",
                    package.name
                ),
            },
        });
    }

    /* a channel moves after the publish, and the version that this
    package was tested with moves with it. the local registry refuses too,
    so a local publish shows what the registry will say. a dev dependency
    never reaches the project that installs the package, so it may */
    if let Some((alias, channel)) = manifest
        .dependencies
        .iter()
        .chain(&manifest.peer_dependencies)
        .find_map(|(alias, dependency)| Some((alias, dependency.channel()?)))
    {
        return Err(Error::PublishChannelDependency {
            alias: alias.clone(),
            channel: channel.to_string(),
        });
    }

    let ids = select_targets(manifest.targets(), &args.targets)?;
    let root = Path::new(".");
    /* a dry run builds too: it shows the archives a real publish would
    produce, and they hold the build output. each compiler runs once, before
    any target packs, so every archive sees the same output */
    let mut builds = BTreeMap::new();
    /* the build resolves the imports of the dependencies, so they install
    first. a fresh clone has no packages folder, and the build then fails.
    the install fast path makes this free when the packages are current */
    let building = manifest
        .targets()
        .iter()
        .any(|target| target.language.builder().is_some() && ids.contains(&target.id()));
    if building && manifest.all_dependencies().next().is_some() {
        let args = super::install::InstallArgs::default();
        super::install::install_project(&args, &manifest, false)?;
    }
    for target in manifest.targets() {
        if let Some(program) = target.language.builder()
            && ids.contains(&target.id())
        {
            builds
                .entry(program)
                .or_insert_with(|| run_build(root, program, None));
        }
    }
    validate_logo(root, package.logo.as_deref())?;
    let package_name = package.name.clone();
    split_package_name(&package_name)?;
    let version = semver::Version::parse(&package.version)?;

    /* the API makes each [package] author a collaborator of this one
    package, and 400s anything not shaped like a GitHub username. catch that
    before packing */
    if let Some(author) = package
        .authors
        .iter()
        .find(|author| !is_github_username(author))
    {
        return Err(Error::ManifestInvalid(format!(
            "author '{author}' is not a GitHub username; [package] authors become collaborators of the package and must be GitHub usernames (no emails or display names)"
        )));
    }

    // the API 400s descriptions past its cap, catch that before packing too
    validate_description(package.description.as_deref())?;

    /* a publish to a channel gets its version from embr, so the author
    does not count prereleases. a version that has a prerelease part is the
    author's own choice and goes out as it is. the version goes into the
    archive's manifest only, and each target of this run gets the same one.

    a `--mirrors-only` run makes no version. it sends the newest one that
    Ember has on the channel, and `on_ember` is what Ember has: each
    version with the ID of its target */
    let on_ember = match args.mirrors_only {
        true => Some(registry::published_targets(&package_name)?),
        false => None,
    };
    let version = match &args.channel {
        Some(channel) if version.pre.is_empty() => {
            let next = match &on_ember {
                Some(held) => {
                    let held: Vec<_> = held.iter().map(|(version, ..)| version.clone()).collect();
                    let newest = highest_channel_number(&version, channel, &held);
                    if newest == 0 {
                        return Err(Error::Mirror {
                            registry: "another registry".to_string(),
                            reason: format!(
                                "Ember has no version of {package_name} {version} on the channel {channel}; publish one with `embr publish --channel {channel}` first"
                            ),
                        });
                    }
                    channel_version(&version, channel, newest)
                }
                None => {
                    let published = published_versions(&package_name, args.local)?;
                    next_channel_version(&version, channel, &published)
                }
            };
            if let Some(package) = &mut manifest.package {
                package.version = next.to_string();
            }
            next
        }
        _ => version,
    };

    /* a workspace member goes out in this same run, so a mirror may not
    have it when embr looks for the dependencies there. the member's own
    ember.toml says whether it goes to that mirror, and under which name */
    let workspace = member_workspace(&manifest, root)?;
    let members: BTreeMap<String, &Manifest> = manifest
        .dependencies
        .iter()
        .chain(&manifest.peer_dependencies)
        .filter_map(|(alias, dependency)| {
            let Dependency::Workspace {
                workspace: name, ..
            } = dependency
            else {
                return None;
            };
            // the conversion below says so when the member is not there
            let member = workspace.as_ref()?.member(name)?;
            Some((alias.clone(), &member.manifest))
        })
        .collect();

    /* workspace deps become registry ones in the archive's manifest,
    the on-disk ember.toml is never touched */
    convert_workspace_dependencies(&mut manifest, root)?;
    convert_local_dependencies(&mut manifest, root)?;
    // the local registry writes its own entry, see `local::publish`
    if !args.local {
        write_index_urls(&mut manifest)?;
    }
    strip_local_tables(&mut manifest);
    strip_dev_channels(&mut manifest);

    let all_targets = std::mem::take(&mut manifest.targets);
    let targets: Vec<Target> = all_targets
        .iter()
        .filter(|target| ids.contains(&target.id()))
        .cloned()
        .collect();
    let count = targets.len();

    /* the mirrors. each archive is packed and each token is found here,
    before the Ember upload: no registry takes a version back, so what can
    fail must fail while nothing is out. `embr pack` writes Ember archives
    alone */
    let mut uploads = Vec::new();
    let mut tokens = BTreeMap::new();
    if !args.local && !args.no_mirrors && !super::pack::active() {
        let registries = mirror::registries(&manifest)?;
        /* a target whose build failed has nothing to pack; its own publish
        says so. each place on a mirror belongs to one target of the whole
        manifest, so `prepare` gets them all, and leaves empty the places
        of the targets that this run does not publish */
        let run: Vec<String> = targets
            .iter()
            .filter(|target| {
                target
                    .language
                    .builder()
                    .is_none_or(|program| !matches!(builds.get(program), Some(Err(_))))
            })
            .map(Target::id)
            .collect();
        let (packed, lines) = mirror::prepare(
            root,
            &mut manifest,
            &all_targets,
            &run,
            &registries,
            &members,
        )?;
        for line in lines {
            println!("{line}");
        }
        uploads = packed;
        if !args.dry_run {
            for registry in &registries {
                tokens.insert(registry.kind.key(), mirror_net::token(registry)?);
            }
        }
    }

    let mut token: Option<String> = None;
    let mut failed = Vec::new();
    let mut mirrors_failed = Vec::new();
    let package = format!("{package_name}@{version}");
    for target in targets {
        let id = target.id();
        let result = match &on_ember {
            Some(held) => {
                let mirrored = uploads.iter().any(|upload| upload.source == id);
                held_target(&target, &builds, mirrored, held, &package_name, &version)
            }
            None => {
                /* the archive's ember.toml holds this one target as a plain
                [target] table, which is all the registry accepts */
                manifest.targets = vec![target];
                publish_target(
                    root, &manifest, &builds, &package, args, oidc_token, &mut token,
                )
            }
        };
        match result {
            Ok(mut record) => {
                let sent =
                    send_mirrors(&uploads, &id, &package, args, &tokens, &mut mirrors_failed);
                if !sent.is_empty() {
                    record["mirrors"] = sent.into();
                }
                published.push(record);
            }
            // one target fails the way a single publish always has
            Err(error) if count == 1 => return Err(error),
            Err(error) => {
                ui::print_error(&format!("{id}: {error}"));
                failed.push(id);
            }
        }
    }

    let mut notes_sent = Ok(());
    if !args.dry_run && !args.mirrors_only && failed.len() < count {
        // a name with no scope is how `embr add` finds a local package
        let (_, short_name) = split_package_name(&package_name)?;
        let name = if args.local {
            short_name
        } else {
            &package_name
        };
        match &args.channel {
            Some(channel) => {
                println!("The channel {channel} now names {version}");
                println!("Install it with `embr add {name} --channel {channel}`");
            }
            None => println!("Install it with `embr add {name}`"),
        }
        if let Some(body) = notes {
            notes_sent = send_notes(args, &package_name, &version, body, token.as_deref());
        }
    }
    // the same run again, for the mirrors alone
    let mut again = "embr publish --mirrors-only".to_string();
    if let Some(channel) = &args.channel {
        again.push_str(&format!(" --channel {channel}"));
    }
    for id in &args.targets {
        again.push_str(&format!(" --target {id}"));
    }
    let mirrors_sent = match mirrors_failed.is_empty() {
        true => Ok(()),
        false => Err(Error::MirrorFailed {
            failed: mirrors_failed,
            again,
        }),
    };
    if !failed.is_empty() {
        /* the failed targets are the error of the run, so the notes and
        the mirrors say theirs here */
        for error in [&notes_sent, &mirrors_sent]
            .into_iter()
            .filter_map(|sent| sent.as_ref().err())
        {
            ui::print_error(&error.to_string());
        }
        return Err(Error::TargetPublishFailed(failed));
    }
    notes_sent?;
    mirrors_sent
}

/** the entry for `--json` of `target` in a `--mirrors-only` run, which
sends nothing to Ember. a mirror gets only what Ember took, so a target
that goes to a mirror must be in `held`, which is what Ember has: each
version with the ID of its target. a build that failed is the error of its
target, as in a full publish. */
fn held_target(
    target: &Target,
    builds: &BTreeMap<&'static str, Result<(), String>>,
    mirrored: bool,
    held: &[(semver::Version, String, bool)],
    name: &str,
    version: &semver::Version,
) -> Result<serde_json::Value, Error> {
    let id = target.id();
    if let Some(program) = target.language.builder()
        && let Some(Err(reason)) = builds.get(program)
    {
        return Err(Error::LanguageBuild {
            program,
            reason: reason.clone(),
        });
    }
    let on_ember = held
        .iter()
        .find(|(other, target, _)| other == version && mirror::target_id(target) == id);
    let refusal = match on_ember {
        _ if !mirrored => None,
        None => Some(format!(
            "Ember has no {name}@{version} ({id}), and a mirror gets only what Ember took; publish it without --mirrors-only first"
        )),
        // Wally has no yank, so the version would stay live there
        Some((.., true)) => Some(format!(
            "{name}@{version} ({id}) is yanked on Ember, and a mirror gets no yanked version"
        )),
        Some(_) => None,
    };
    if let Some(reason) = refusal {
        return Err(Error::Mirror {
            registry: "another registry".to_string(),
            reason,
        });
    }
    Ok(serde_json::json!({ "name": name, "version": version.to_string(), "target": id }))
}

/** sends each mirror archive that is made from the target `id`, after
Ember took that target. a mirror that fails does not stop the others: its
name goes to `failed`, and the run ends with an error that names the way
to send it again. gives the entries for `--json`. */
fn send_mirrors(
    uploads: &[mirror::Upload],
    id: &str,
    package: &str,
    args: &PublishArgs,
    tokens: &BTreeMap<&'static str, String>,
    failed: &mut Vec<String>,
) -> Vec<serde_json::Value> {
    let mut sent = Vec::new();
    for upload in uploads.iter().filter(|upload| upload.source == id) {
        let key = upload.registry.kind.key();
        let (name, slot) = (&upload.registry.name, upload.slot);
        let version = package.rsplit_once('@').map_or("", |(_, version)| version);
        let status = if args.dry_run {
            println!(
                "Would mirror {package} to {key} as {name}@{version} ({slot}), {} bytes",
                upload.archive.len()
            );
            "dry-run"
        } else {
            let result = ui::with_spinner(&format!("Uploading to {key}"), || {
                mirror_net::publish(&upload.registry, &tokens[key], &upload.archive)
            });
            match result {
                Ok(true) => {
                    ui::print_success(&format!("Mirrored {package} to {key} as {name} ({slot})"));
                    "published"
                }
                Ok(false) => {
                    println!("{key} has {name}@{version} ({slot}) already");
                    "exists"
                }
                Err(error) => {
                    ui::print_error(&error.to_string());
                    failed.push(format!("{key} ({slot})"));
                    "failed"
                }
            }
        };
        sent.push(serde_json::json!({
            "registry": key,
            "name": name,
            "slot": slot,
            "bytes": upload.archive.len(),
            "status": status,
        }));
    }
    sent
}

/** sends the `--notes` text for a version that this run published. the
credential is the one of the upload: the Ember token, else a fresh Actions
OIDC token for a trusted publisher. the version is out by now, so a failure
says so and gives the command that sends the notes again. */
fn send_notes(
    args: &PublishArgs,
    package: &str,
    version: &semver::Version,
    body: &str,
    token: Option<&str>,
) -> Result<(), Error> {
    let trusted = match token {
        Some(_) => None,
        None => provenance::actions_token(),
    };
    ui::with_spinner("Sending the release notes", || {
        registry::notes(token, trusted.as_deref(), package, version, Some(body))
    })
    .map_err(|error| Error::NotesNotSent {
        package: format!("{package}@{version}"),
        file: args
            .notes
            .as_deref()
            .unwrap_or(Path::new("<file>"))
            .display()
            .to_string(),
        reason: error.to_string(),
    })?;
    ui::print_success(&format!("Sent the release notes of {package}@{version}"));
    Ok(())
}

/** each version of `name` that the registry holds, yanked ones included,
or that the local registry holds. none for a package that is not there
yet. */
fn published_versions(name: &str, local: bool) -> Result<Vec<semver::Version>, Error> {
    if !local {
        return registry::published_versions(name);
    }
    let index =
        crate::registry::index::Index::open(local::NAME, crate::registry::index::Refresh::Never)?;
    match index.read(name) {
        Ok((entries, _)) => Ok(entries.into_iter().map(|entry| entry.version).collect()),
        Err(Error::PackageNotFound { .. }) => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/** `version` with the prerelease `<channel>.<n>`. `n` is one more than the
highest that `published` has for this version and channel, and 1 when it
has none. */
fn next_channel_version(
    version: &semver::Version,
    channel: &str,
    published: &[semver::Version],
) -> semver::Version {
    let highest = highest_channel_number(version, channel, published);
    channel_version(version, channel, highest + 1)
}

/// `version` with the prerelease `<channel>.<number>`.
fn channel_version(version: &semver::Version, channel: &str, number: u64) -> semver::Version {
    let mut next = version.clone();
    next.pre = semver::Prerelease::new(&format!("{channel}.{number}"))
        .expect("a channel name is a prerelease identifier");
    next
}

/** the highest `n` of a `<version>-<channel>.<n>` in `published`, and 0
when it has none. */
fn highest_channel_number(
    version: &semver::Version,
    channel: &str,
    published: &[semver::Version],
) -> u64 {
    published
        .iter()
        .filter(|other| {
            (other.major, other.minor, other.patch) == (version.major, version.minor, version.patch)
        })
        .filter_map(|other| {
            other
                .pre
                .as_str()
                .strip_prefix(channel)?
                .strip_prefix('.')?
                .parse::<u64>()
                .ok()
        })
        .max()
        .unwrap_or(0)
}

/** the IDs of the targets that `selected` names, in manifest order, or of
every target when it names none. an ID that no target has is an error that
lists the valid ones. */
fn select_targets(targets: &[Target], selected: &[String]) -> Result<Vec<String>, Error> {
    if targets.is_empty() {
        return Err(Error::ManifestInvalid(
            "publishing requires a [target] section with an environment".to_string(),
        ));
    }
    let ids: Vec<String> = targets.iter().map(Target::id).collect();
    if let Some(unknown) = selected.iter().find(|id| !ids.contains(id)) {
        return Err(Error::UnknownTarget {
            id: unknown.clone(),
            valid: ids.join(", "),
        });
    }
    Ok(ids
        .into_iter()
        .filter(|id| selected.is_empty() || selected.contains(id))
        .collect())
}

/** packs and uploads the one target that `manifest` holds. `builds` has
the outcome of each compiler that the selected targets need. `token` is
the Ember token, read on the first upload and kept for the next. a trusted
publish keeps none. gives the entry of the archive for `--json`. */
fn publish_target(
    root: &Path,
    manifest: &Manifest,
    builds: &BTreeMap<&'static str, Result<(), String>>,
    package: &str,
    args: &PublishArgs,
    oidc_token: Option<&str>,
    token: &mut Option<String>,
) -> Result<serde_json::Value, Error> {
    let target = manifest.target().expect("publish sets one target");
    let id = target.id();
    if let Some(program) = target.language.builder() {
        if let Some(Err(reason)) = builds.get(program) {
            return Err(Error::LanguageBuild {
                program,
                reason: reason.clone(),
            });
        }
        check_built_main(root, target.main.as_deref(), program)?;
    }

    let files = pack::packed_files(root, manifest)?;
    let held_back = pack::held_back(root, manifest)?;
    if !held_back.is_empty() {
        let names: Vec<String> = held_back.iter().map(|file| pack::tar_path(file)).collect();
        eprintln!(
            "warning: embr leaves {} out of {package}, because {} named like a file that holds a secret; to publish one anyway, name it in `includes` by its whole path",
            names.join(", "),
            if names.len() == 1 {
                "it is"
            } else {
                "they are"
            }
        );
    }
    let owned = pack::check_file_features(root, manifest, &files)?;
    if let Some(highlight) = &manifest.highlight {
        highlight::check(highlight).map_err(Error::HighlightInvalid)?;
    }
    /* binary .rbxm models ship as they are, and the registry scans them.
    it refuses .rbxmx, so this says so before any upload */
    if let Some(xml) = files.iter().find(|file| {
        file.extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("rbxmx"))
    }) {
        return Err(Error::XmlModel(pack::tar_path(xml)));
    }
    let archive = ui::with_spinner(&format!("Packing {id}"), || pack::pack(root, manifest))?;

    /* the API answers 413 past its cap, failing here saves the upload
    and lets --dry-run catch it too */
    if archive.len() > registry::MAX_ARCHIVE_BYTES {
        return Err(Error::PublishTooLarge {
            size_mb: archive.len() as f64 / (1024.0 * 1024.0),
            limit_mb: (registry::MAX_ARCHIVE_BYTES / (1024 * 1024)) as u64,
        });
    }

    let (name, version) = package.rsplit_once('@').unwrap_or((package, ""));
    let mut record = serde_json::json!({
        "name": name,
        "version": version,
        "target": id,
        "bytes": archive.len(),
    });
    // as `member` in the document of an update: the key is there when it says something
    if let Some(channel) = &args.channel {
        record["channel"] = channel.as_str().into();
    }

    let entry = entry_line(root, target.main.as_deref());
    if entry.is_none() {
        eprintln!(
            "warning: {package} has no entry point and no modules to collect, so a link to it requires nothing"
        );
    }

    let destination = if args.local {
        "the local registry".to_string()
    } else {
        registry::without_userinfo(&registry::api_url())
    };
    // `embr pack` takes the archive here, in place of the upload
    if let Some(written) = super::pack::intercept(manifest, &id, &archive) {
        return written.map(|()| record);
    }
    if args.dry_run {
        println!(
            "Would publish {package} ({id}) to {destination}, {} bytes:",
            archive.len()
        );
        for file in &files {
            println!("  {}", file.display());
        }
        if let Some(entry) = entry {
            println!("Entry: {entry}");
        }
        if let Some(channel) = &args.channel {
            println!("Channel: {channel} would name {version}");
        }
        if let Some(notes) = &args.notes {
            println!("Release notes: {}", notes.display());
        }
        for feature in &owned {
            let count = feature.files.len();
            println!(
                "Feature {}: entry {}, {count} file{}:",
                feature.name,
                pack::tar_path(&feature.entry),
                if count == 1 { "" } else { "s" }
            );
            for file in &feature.files {
                println!("  {}", file.display());
            }
        }
        return Ok(record);
    }

    if args.local {
        local::publish(manifest, &archive, args.channel.as_deref())?;
        ui::print_success(&format!("Published {package} ({id}) to the local registry"));
        return Ok(record);
    }

    // EMBER_TOKEN or the stored login first
    let stored = match token.take() {
        Some(stored) => Some(stored),
        None => auth::token()?,
    };
    /* with neither, in a GitHub Actions job with id-token: write, the OIDC
    token is the credential of a trusted publisher. never the browser login
    there, CI has no one to approve it. a fresh token for each upload, since
    one lasts only minutes and a workspace publish makes many uploads */
    if stored.is_none()
        && let Some(trusted) = provenance::actions_token()
    {
        upload(None, Some(&trusted), &archive, args.channel.as_deref())?;
        ui::print_success(&format!("Published {package} ({id})"));
        return Ok(record);
    }
    // the browser login only when there is no token at all, and never in CI
    let stored = match stored {
        Some(stored) => stored,
        None if std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true") => {
            return Err(Error::NoTokenInActions);
        }
        None => auth::login()?.token,
    };
    let channel = args.channel.as_deref();
    let stored = match upload(Some(&stored), oidc_token, &archive, channel) {
        // CI has no one to approve a login
        Err(Error::PublishFailed { status: 401, .. }) if auth::env_token().is_some() => {
            return Err(Error::TokenRejected);
        }
        /* 401 means the stored token was revoked or expired, not that this
        publish is doomed. forget it, log in fresh, retry once */
        Err(Error::PublishFailed { status: 401, .. }) => {
            auth::clear()?;
            eprintln!("warning: the registry rejected the stored token; logging in again");
            let fresh = auth::login()?.token;
            upload(Some(&fresh), oidc_token, &archive, channel)?;
            fresh
        }
        other => {
            other?;
            stored
        }
    };
    *token = Some(stored);

    ui::print_success(&format!("Published {package} ({id})"));
    Ok(record)
}

/** the workspace that the members among the dependencies of `manifest`
come from. None when no dependency names a member, or when the project is
in no workspace. */
fn member_workspace(manifest: &Manifest, project_dir: &Path) -> Result<Option<Workspace>, Error> {
    if !manifest
        .all_dependencies()
        .chain(&manifest.peer_dependencies)
        .any(|(_, dependency)| matches!(dependency, Dependency::Workspace { .. }))
    {
        return Ok(None);
    }
    if manifest.workspace_members().is_empty() {
        workspace::containing(project_dir)
    } else {
        Workspace::open(project_dir).map(Some)
    }
}

/** rewrites workspace deps into registry ones, pesde's conversion exactly.
the requirement is the specifier's version type applied to the member's
current on-disk version, `^` + `1.2.3` -> `^1.2.3`, and a full requirement
passes through. the member's `default` index url gets baked in when
it points somewhere other than embr's own registry. */
fn convert_workspace_dependencies(
    manifest: &mut Manifest,
    project_dir: &Path,
) -> Result<(), Error> {
    let workspace = member_workspace(manifest, project_dir)?;

    for (alias, dependency) in manifest
        .dependencies
        .iter_mut()
        .chain(&mut manifest.dev_dependencies)
        .chain(&mut manifest.peer_dependencies)
    {
        let Dependency::Workspace {
            workspace: name,
            version,
            target,
            entry,
            features,
            default_features,
            ..
        } = dependency
        else {
            continue;
        };
        let workspace = workspace
            .as_ref()
            .ok_or_else(|| Error::NotInWorkspace(alias.clone()))?;
        let member = workspace
            .member(name)
            .ok_or_else(|| Error::NoWorkspaceMember(name.clone()))?;
        /* `member()` matched on the [package] name, so a member without one
        was never a candidate and this cannot be the missing-table case */
        let member_package = member
            .manifest
            .package
            .as_ref()
            .ok_or_else(|| Error::NoWorkspaceMember(name.clone()))?;
        let member_version = semver::Version::parse(&member_package.version)?;

        *dependency = Dependency::Registry {
            name: name.clone(),
            version: workspace_version_req(version, &member_version)?,
            channel: None,
            index: member
                .manifest
                .indices
                .get(DEFAULT_INDEX_NAME)
                .filter(|url| url.as_str() != DEFAULT_INDEX_URL)
                .cloned(),
            // the specifier's `target` is the consumer's choice either way
            target: target.clone(),
            /* and so is `entry`: it says which module of the member to link,
            which is the same module once it publishes */
            entry: entry.clone(),
            key: None,
            optional: false,
            // the features it turns on in the member stay on
            features: features.clone(),
            default_features: *default_features,
            unknown: Default::default(),
        };
    }
    Ok(())
}

/** rewrites path and git dependencies into registry ones, Cargo's rule. a
project that installs the package cannot reach this computer's folders or
a commit it never named, so the entry needs a registry `version`, and the
archive keeps only the registry part. its `name` is the entry's, else the
package's own. a dev dependency without a `version` drops out, since only
this project's tests use it. */
fn convert_local_dependencies(manifest: &mut Manifest, project_dir: &Path) -> Result<(), Error> {
    for (dev, table) in [
        (false, &mut manifest.dependencies),
        (true, &mut manifest.dev_dependencies),
        (false, &mut manifest.peer_dependencies),
    ] {
        let mut dropped = Vec::new();
        for (alias, dependency) in table.iter_mut() {
            let (kind, name, version, index, target, entry) = match dependency {
                Dependency::Path {
                    name,
                    version,
                    index,
                    target,
                    entry,
                    ..
                } => ("path", name, version, index, target, entry),
                Dependency::Git {
                    name,
                    version,
                    index,
                    target,
                    entry,
                    ..
                } => ("git", name, version, index, target, entry),
                Dependency::Registry { .. } | Dependency::Workspace { .. } => continue,
            };
            let Some(version) = version.clone() else {
                if dev {
                    dropped.push(alias.clone());
                    continue;
                }
                return Err(Error::PublishLocalDependency {
                    alias: alias.clone(),
                    kind,
                });
            };
            let (name, index, target, entry) =
                (name.clone(), index.clone(), target.clone(), entry.clone());
            // the features it turns on stay on, as for a workspace entry
            let (features, default_features) = (
                dependency.features().to_vec(),
                dependency.default_features(),
            );
            let name = match name {
                Some(name) => name,
                None => own_name(alias, dependency, project_dir)?,
            };
            *dependency = Dependency::Registry {
                name,
                version,
                channel: None,
                index,
                target,
                entry,
                key: None,
                optional: false,
                features,
                default_features,
                unknown: Default::default(),
            };
        }
        for alias in dropped {
            table.remove(&alias);
        }
    }
    Ok(())
}

/// the [package] name of a path folder or of a git commit, for [`convert_local_dependencies`].
fn own_name(alias: &str, dependency: &Dependency, project_dir: &Path) -> Result<String, Error> {
    let (manifest, at) = match dependency {
        Dependency::Path { path, .. } => {
            let file = manifest_in(&workspace::lexical(&project_dir.join(path)));
            if !file.exists() {
                return Err(Error::PathDependencyMissing {
                    alias: alias.to_string(),
                    path: path.clone(),
                });
            }
            (Manifest::load_from(&file)?, path.clone())
        }
        Dependency::Git {
            git,
            rev,
            tag,
            branch,
            ..
        } => {
            let reference = Reference::of(rev.as_deref(), tag.as_deref(), branch.as_deref());
            let (_, text) = crate::registry::index::git::locate(git, &reference, None, false)?;
            (Manifest::parse(&text)?, git.clone())
        }
        Dependency::Registry { .. } | Dependency::Workspace { .. } => {
            unreachable!("only path and git entries need a name")
        }
    };
    manifest
        .name()
        .map(str::to_string)
        .ok_or_else(|| Error::LocalNameMissing {
            alias: alias.to_string(),
            at,
        })
}

/** writes the URL of each dependency's index in place of its name, so the
index entry that the registry makes from the archive names a URL. a name
reads through [indices], then the names that embr knows: ember, wally,
pesde and forest. an entry with no `index` gets the URL of the project's
default index, unless that is ember's own. an index that a project which
installs the package cannot reach is an error. */
fn write_index_urls(manifest: &mut Manifest) -> Result<(), Error> {
    let indices = manifest.indices.clone();
    let default = manifest.index_url(None)?.to_string();
    for (alias, dependency) in manifest
        .dependencies
        .iter_mut()
        .chain(&mut manifest.dev_dependencies)
        .chain(&mut manifest.peer_dependencies)
    {
        let Dependency::Registry { index, .. } = dependency else {
            continue;
        };
        let url = match index.as_deref() {
            None => default.clone(),
            Some(name) => indices
                .get(name)
                .map(String::to_string)
                .or_else(|| crate::registry::index::named_index_url(name).map(str::to_string))
                .or_else(|| {
                    name.eq_ignore_ascii_case(local::NAME)
                        .then(|| local::NAME.to_string())
                })
                .ok_or_else(|| Error::PublishUnknownIndex {
                    alias: alias.clone(),
                    index: name.to_string(),
                })?,
        };
        if url == local::NAME {
            return Err(Error::PublishLocalIndex {
                alias: alias.clone(),
            });
        }
        *index = (url != DEFAULT_INDEX_URL).then_some(url);
    }
    Ok(())
}

/** tables that never travel, dropped from the archive's manifest.
[overrides] is only ever consulted on the installing project, and its
alias-form values refer to aliases only this manifest has. [patches] points
at files in this repo, which the archive doesn't carry. shipping either
would just mislead readers of the packed manifest. a dependency's link
key stays home too: in the archive, every reader of the package gets the
link. [dev-dependencies] and [peer-dependencies] ship, so the registry
can show them and a consumer's install can check the peers. */
fn strip_local_tables(manifest: &mut Manifest) {
    manifest.overrides.clear();
    manifest.patches.clear();
    for dependency in manifest
        .dependencies
        .values_mut()
        .chain(manifest.dev_dependencies.values_mut())
        .chain(manifest.peer_dependencies.values_mut())
    {
        if let Dependency::Registry { key, .. } = dependency {
            *key = None;
        }
    }
}

/** takes `channel` off each dev dependency of the archive's manifest. the
registry reads that manifest and knows no channel there. an entry with no
`version` drops out, as a path dev dependency without one does: only the
tests of this project use it. */
fn strip_dev_channels(manifest: &mut Manifest) {
    manifest.dev_dependencies.retain(|_, dependency| {
        let Dependency::Registry {
            version, channel, ..
        } = dependency
        else {
            return true;
        };
        channel.take().is_none() || !version.is_empty()
    });
}

/// registry caps descriptions at 200 chars, counted as chars, not bytes.
fn validate_description(description: Option<&str>) -> Result<(), Error> {
    let Some(description) = description else {
        return Ok(());
    };
    let length = description.chars().count();
    if length > registry::MAX_DESCRIPTION_CHARS {
        return Err(Error::ManifestInvalid(format!(
            "description is {length} characters; the registry allows at most {}",
            registry::MAX_DESCRIPTION_CHARS
        )));
    }
    Ok(())
}

fn upload(
    token: Option<&str>,
    oidc_token: Option<&str>,
    archive: &[u8],
    channel: Option<&str>,
) -> Result<(), Error> {
    ui::with_spinner("Uploading package", || {
        registry::publish(token, oidc_token, archive, channel)
    })
}

/** runs `{program} build` in `root`, the build of an Alloy or Loom
package. such a package ships its sources and the Luau that the build
writes from them, so a plain Luau project can use it. the build runs here
and not in a hook, so a forgotten hook cannot publish stale output.
`compiler` stands in for the program on PATH, for tests. Err is the reason
for an [`Error::LanguageBuild`]. */
fn run_build(root: &Path, program: &'static str, compiler: Option<&Path>) -> Result<(), String> {
    println!("Running {program} build");
    let status = std::process::Command::new(compiler.unwrap_or(Path::new(program)))
        .arg("build")
        .current_dir(root)
        .status()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => format!("the {program} command is not on PATH"),
            _ => format!("it could not start: {error}"),
        })?;
    if !status.success() {
        return Err(match status.code() {
            Some(code) => format!("it exited with status {code}"),
            None => "a signal stopped it".to_string(),
        });
    }
    Ok(())
}

/// refuses a `main` that does not name the Luau file that `program` built.
fn check_built_main(root: &Path, main: Option<&str>, program: &'static str) -> Result<(), Error> {
    let not_built = |detail: String| Error::MainNotBuilt { program, detail };
    match main {
        None => Err(not_built("ember.toml has no main".to_string())),
        Some(main) if !main.ends_with(".luau") => {
            Err(not_built(format!("ember.toml says '{main}'")))
        }
        Some(main) if !root.join(main).is_file() => Err(not_built(format!(
            "'{main}' does not exist after the build"
        ))),
        Some(_) => Ok(()),
    }
}

/** what a link to this target requires, found the way install finds it:
`main`, then what the package ships, then a guess, then a collection. a
module shows as its file, a collection as its members. None = nothing a
link can require. */
fn entry_line(root: &Path, main: Option<&str>) -> Option<String> {
    let entry = main
        .map(package::normalize_entry)
        .or_else(|| package::entry_point(root))
        .or_else(|| package::guess_entry(root))
        .or_else(|| package::collection_root(root))?;
    let members = package::collection_members(root, &entry);
    if !members.is_empty() {
        return Some(format!(
            "collection of {} modules ({})",
            members.len(),
            members.join(", ")
        ));
    }
    let source = package::entry_source(root, &entry)?;
    Some(pack::tar_path(source.strip_prefix(root).unwrap_or(&source)))
}

/** checked here so a bad logo fails before the upload. the registry checks
the file's bytes again, this only catches the plain mistakes. */
fn validate_logo(root: &Path, logo: Option<&str>) -> Result<(), Error> {
    let Some(logo) = logo else {
        return Ok(());
    };
    let extension = Path::new(logo)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase);
    if !matches!(
        extension.as_deref(),
        Some("png" | "jpg" | "jpeg" | "webp" | "gif")
    ) {
        return Err(Error::LogoInvalid(format!(
            "'{logo}' must be a .png, .jpg, .webp, or .gif file"
        )));
    }
    let size = std::fs::metadata(root.join(logo))
        .map_err(|_| Error::LogoInvalid(format!("'{logo}' does not exist")))?
        .len();
    if size > registry::MAX_LOGO_BYTES {
        return Err(Error::LogoInvalid(format!(
            "'{logo}' is {} KiB; the registry takes at most {} KiB",
            size.div_ceil(1024),
            registry::MAX_LOGO_BYTES / 1024
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn workspace_dependencies_convert_to_registry_specs() {
        let base = std::env::temp_dir().join("embr-test-publish-convert");
        let _ = fs::remove_dir_all(&base);

        let write = |path: &str, contents: &str| {
            let path = base.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        };
        write(
            "ember.toml",
            "[package]\nname = \"acme/root\"\nversion = \"0.0.0\"\nprivate = true\n\n\
             [target]\nenvironment = \"roblox\"\nworkspace = [\"packages/*\"]\n",
        );
        write(
            "packages/core/ember.toml",
            "[package]\nname = \"acme/core\"\nversion = \"1.2.3\"\n\n[target]\nenvironment = \"roblox\"\n",
        );
        write(
            "packages/extra/ember.toml",
            "[package]\nname = \"acme/extra\"\nversion = \"0.2.0\"\n\n[target]\nenvironment = \"roblox\"\n\n\
             [dependencies]\ncore = { workspace = \"acme/core\", version = \"~\" }\n\n\
             [dev-dependencies]\ntools = { workspace = \"acme/core\", version = \"=\" }\n",
        );

        let member_dir = base.join("packages/extra");
        let mut manifest = Manifest::load_from(&member_dir.join("ember.toml")).unwrap();
        convert_workspace_dependencies(&mut manifest, &member_dir).unwrap();

        /* "~" + the member's on-disk 1.2.3 -> "~1.2.3", no index written
        since the member publishes to embr's own registry */
        assert!(matches!(
            &manifest.dependencies["core"],
            Dependency::Registry { name, version, index: None, .. }
                if name == "acme/core" && version == "~1.2.3"
        ));
        // a dev dependency converts the same way
        assert!(matches!(
            &manifest.dev_dependencies["tools"],
            Dependency::Registry { name, version, .. } if name == "acme/core" && version == "=1.2.3"
        ));
        // the converted spec is what the packed manifest carries
        let serialized = toml::to_string(&manifest).unwrap();
        assert!(serialized.contains(r#"name = "acme/core""#));
        assert!(serialized.contains(r#"version = "~1.2.3""#));
        assert!(!serialized.contains("workspace"));

        // a member outside any workspace can't publish workspace deps
        let lonely = base.join("lonely");
        fs::create_dir_all(&lonely).unwrap();
        let mut orphaned = manifest;
        orphaned.dependencies.insert(
            "again".to_string(),
            Dependency::Workspace {
                workspace: "acme/core".to_string(),
                version: "^".to_string(),
                target: None,
                entry: None,
                features: Vec::new(),
                default_features: true,
                unknown: Default::default(),
            },
        );
        assert!(matches!(
            convert_workspace_dependencies(&mut orphaned, &lonely),
            Err(Error::NotInWorkspace(_))
        ));

        let _ = fs::remove_dir_all(&base);
    }

    /** Cargo's rule: a path or git dependency publishes only with a
    registry `version`, and then as its registry part alone. the name comes
    from the entry, else from the folder. a dev dependency without one drops
    out. */
    #[test]
    fn path_and_git_dependencies_publish_as_their_registry_part() {
        let base = std::env::temp_dir().join("embr-test-publish-local");
        let _ = fs::remove_dir_all(&base);
        let lib = base.join("lib");
        fs::create_dir_all(&lib).unwrap();
        fs::write(
            lib.join("ember.toml"),
            "[package]\nname = \"acme/lib\"\nversion = \"1.2.0\"\n",
        )
        .unwrap();
        let project = base.join("game");
        let parse = |text: &str| -> Manifest { toml::from_str(text).unwrap() };

        let mut manifest = parse(
            "[dependencies]\n\
             lib = { path = \"../lib\", version = \"^1.2.0\", entry = \"src\" }\n\
             ui = { git = \"https://github.com/acme/ui\", tag = \"v2.0.0\", name = \"acme/ui\", version = \"^2\", index = \"mine\" }\n\n\
             [dev-dependencies]\nspec = { path = \"../spec\" }\n",
        );
        convert_local_dependencies(&mut manifest, &project).unwrap();
        assert!(matches!(
            &manifest.dependencies["lib"],
            Dependency::Registry { name, version, entry: Some(entry), .. }
                if name == "acme/lib" && version == "^1.2.0" && entry == "src"
        ));
        assert!(matches!(
            &manifest.dependencies["ui"],
            Dependency::Registry { name, index: Some(index), .. } if name == "acme/ui" && index == "mine"
        ));
        assert!(manifest.dev_dependencies.is_empty());
        let serialized = toml::to_string(&manifest).unwrap();
        assert!(
            !serialized.contains("path") && !serialized.contains("git"),
            "{serialized}"
        );

        for kind in ["path = \"../lib\"", "git = \"https://github.com/acme/ui\""] {
            let mut manifest = parse(&format!("[dependencies]\nlib = {{ {kind} }}\n"));
            let error = convert_local_dependencies(&mut manifest, &project).unwrap_err();
            assert!(
                matches!(&error, Error::PublishLocalDependency { alias, .. } if alias == "lib"),
                "{error}"
            );
        }
        let mut manifest = parse("[peer-dependencies]\nlib = { path = \"../lib\" }\n");
        assert_eq!(
            convert_local_dependencies(&mut manifest, &project)
                .unwrap_err()
                .to_string(),
            "Dependency 'lib' is a path dependency without a registry `version`, so a project that installs this package cannot get it. Add `version` to the entry: publish then writes the registry part (`name`, `version`, `index`) in place of the path, as Cargo does"
        );
        let _ = fs::remove_dir_all(&base);
    }

    /** the archive names each dependency's index by URL: an [indices] key,
    a name that embr knows, and the project's default. ember's own index
    stays unnamed. a name that resolves to nothing, or to the local
    registry, stops the publish. */
    #[test]
    fn publish_writes_index_urls_in_place_of_names() {
        let manifest = |dependencies: &str| -> Manifest {
            toml::from_str(&format!(
                "[indices]\nteam = \"https://github.com/acme/index\"\ndefault = \"https://github.com/pesde-pkg/index\"\n\n\
                 [dependencies]\n{dependencies}"
            ))
            .unwrap()
        };
        let mut packed = manifest(
            "own = { name = \"a/own\", version = \"^1\", index = \"team\" }\n\
             promise = { name = \"evaera/promise\", version = \"^4\", index = \"wally\" }\n\
             core = { name = \"chief/core\", version = \"^0.2\", index = \"ember\" }\n\
             bare = { name = \"a/bare\", version = \"^1\" }\n",
        );
        write_index_urls(&mut packed).unwrap();
        let index = |alias: &str| match &packed.dependencies[alias] {
            Dependency::Registry { index, .. } => index.clone(),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            index("own").as_deref(),
            Some("https://github.com/acme/index")
        );
        assert_eq!(
            index("promise").as_deref(),
            Some("https://github.com/UpliftGames/wally-index")
        );
        assert_eq!(index("core"), None);
        assert_eq!(
            index("bare").as_deref(),
            Some("https://github.com/pesde-pkg/index")
        );

        let mut unknown = manifest("x = { name = \"a/x\", version = \"^1\", index = \"nope\" }\n");
        assert!(matches!(
            write_index_urls(&mut unknown),
            Err(Error::PublishUnknownIndex { alias, index }) if alias == "x" && index == "nope"
        ));
        let mut local = manifest("x = { name = \"a/x\", version = \"^1\", index = \"local\" }\n");
        assert!(matches!(
            write_index_urls(&mut local),
            Err(Error::PublishLocalIndex { alias }) if alias == "x"
        ));
    }

    #[test]
    fn publish_strips_overrides_patches_and_link_keys() {
        let mut manifest: Manifest = toml::from_str(
            "[package]\nname = \"acme/x\"\nversion = \"1.0.0\"\n\n\
             [target]\nenvironment = \"roblox\"\n\n\
             [dependencies]\nfoo = { name = \"acme/foo\", version = \"^1\", key = \"0123456789abcdef0123456789abcdef\" }\n\n\
             [dev-dependencies]\nlest = { name = \"alloy/lest\", version = \"^0.2\", key = \"fedcba9876543210fedcba9876543210\" }\n\n\
             [overrides]\n\"a.b\" = \"acme/fork\"\n\n\
             [patches]\n\"acme/dep@1.0.0\" = \"patches/acme_dep@1.0.0.patch\"\n",
        )
        .unwrap();
        assert!(!manifest.overrides.is_empty());
        assert!(!manifest.patches.is_empty());

        strip_local_tables(&mut manifest);
        let serialized = toml::to_string(&manifest).unwrap();
        assert!(!serialized.contains("overrides"), "{serialized}");
        assert!(!serialized.contains("patches"), "{serialized}");
        assert!(!serialized.contains("0123456789abcdef"), "{serialized}");
        assert!(serialized.contains("acme/foo"), "{serialized}");
        // dev dependencies ship for the registry to show, without their keys
        assert!(!serialized.contains("fedcba9876543210"), "{serialized}");
        let packed: Manifest = toml::from_str(&serialized).unwrap();
        assert!(matches!(
            &packed.dev_dependencies["lest"],
            Dependency::Registry { name, key: None, .. } if name == "alloy/lest"
        ));
    }

    /// `pack` writes the manifest that `strip_local_tables` leaves.
    #[test]
    fn the_packed_manifest_keeps_requires() {
        let mut manifest: Manifest = toml::from_str(
            "[package]\nname = \"alloy/lattice\"\nversion = \"1.0.0\"\n\n\
             [target]\nenvironment = \"lune\"\nlanguage = \"alloy\"\n\
             requires = { lune = \">=0.9.0\", alloy = \"^0.4.0\" }\n",
        )
        .unwrap();
        strip_local_tables(&mut manifest);
        let packed: Manifest = toml::from_str(&toml::to_string(&manifest).unwrap()).unwrap();
        let requires = &packed.target().unwrap().requires;
        assert_eq!(requires["lune"], ">=0.9.0");
        assert_eq!(requires["alloy"], "^0.4.0");
    }

    #[test]
    fn a_channel_publish_counts_from_the_versions_of_its_own_line() {
        let published: Vec<semver::Version> = [
            "1.2.0",
            "1.2.0-beta.9",
            "1.3.0-beta.1",
            "1.3.0-beta.4",
            "1.3.0-beta.x",
            "1.3.0-beta",
            "1.3.0-beta-2.6",
            "1.3.0-rc.7",
        ]
        .iter()
        .map(|version| semver::Version::parse(version).unwrap())
        .collect();
        let next = |version: &str, channel: &str| {
            let version = semver::Version::parse(version).unwrap();
            next_channel_version(&version, channel, &published).to_string()
        };
        assert_eq!(next("1.3.0", "beta"), "1.3.0-beta.5");
        assert_eq!(next("1.3.0", "rc"), "1.3.0-rc.8");
        assert_eq!(next("1.3.0", "beta-2"), "1.3.0-beta-2.7");
        assert_eq!(next("1.3.0", "next"), "1.3.0-next.1");
        assert_eq!(next("1.4.0", "beta"), "1.4.0-beta.1");
    }

    #[test]
    fn descriptions_past_the_cap_are_rejected() {
        assert!(validate_description(None).is_ok());
        assert!(validate_description(Some("short and sweet")).is_ok());
        assert!(validate_description(Some(&"a".repeat(200))).is_ok());
        assert!(matches!(
            validate_description(Some(&"a".repeat(201))),
            Err(Error::ManifestInvalid(_))
        ));
        // chars, not bytes, 200 two-byte chars are still fine
        assert!(validate_description(Some(&"é".repeat(200))).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn built_languages_need_a_build_and_a_built_main() {
        let base = std::env::temp_dir().join("embr-test-publish-build");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("out")).unwrap();
        let build = |compiler: &str| run_build(&base, "alloy", Some(Path::new(compiler)));
        let check = |main: Option<&str>| check_built_main(&base, main, "alloy");

        // `true` stands in for a build that works, `false` for one that fails
        assert!(build("true").is_ok());
        assert!(build("false").unwrap_err().contains("status 1"));
        assert!(build("embr-test-no-compiler").unwrap_err().contains("PATH"));
        // main must name built Luau, and the build must have written it
        for main in [None, Some("src/init.aly"), Some("out/init.luau")] {
            assert!(
                matches!(check(main), Err(Error::MainNotBuilt { .. })),
                "{main:?}"
            );
        }
        fs::write(base.join("out/init.luau"), "return {}").unwrap();
        assert!(check(Some("out/init.luau")).is_ok());

        let _ = fs::remove_dir_all(&base);
    }

    /// a dry run names the module a link requires, or the members of a collection.
    #[test]
    fn the_entry_line_names_a_module_or_a_collection() {
        let base = std::env::temp_dir().join("embr-test-publish-entry");
        let _ = fs::remove_dir_all(&base);
        for file in ["src/Signal.luau", "src/Promise.luau", "lib/init.luau"] {
            let path = base.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "return {}\n").unwrap();
        }

        assert_eq!(
            entry_line(&base, Some("lib/init.luau")).as_deref(),
            Some("lib/init.luau")
        );
        assert_eq!(
            entry_line(&base, Some("src")).as_deref(),
            Some("collection of 2 modules (Promise, Signal)")
        );
        // nothing stated, and the conventional `lib/init.luau` wins
        assert_eq!(entry_line(&base, None).as_deref(), Some("lib/init.luau"));
        fs::remove_dir_all(base.join("lib")).unwrap();
        assert_eq!(
            entry_line(&base, None).as_deref(),
            Some("collection of 2 modules (Promise, Signal)")
        );
        fs::remove_dir_all(base.join("src")).unwrap();
        assert_eq!(entry_line(&base, None), None);

        let _ = fs::remove_dir_all(&base);
    }

    /// one package for Roblox in Luau and in Alloy, and for Luau in Luwu.
    const THREE_TARGETS: &str = "[package]\nname = \"acme/multi\"\nversion = \"1.0.0\"\n\n\
        [[target]]\nenvironment = \"roblox\"\nmain = \"luau/init.luau\"\nincludes = [\"luau\"]\n\n\
        [[target]]\nenvironment = \"roblox\"\nlanguage = \"alloy\"\nmain = \"out/init.luau\"\n\
        includes = [\"src\", \"out\"]\n\n\
        [[target]]\nenvironment = \"luau\"\nlanguage = \"luwu\"\nmain = \"luwu/init.luwu\"\n\
        includes = [\"luwu\"]\n";

    /// a project dir for [`THREE_TARGETS`], the Alloy build already run.
    fn three_target_project(name: &str) -> std::path::PathBuf {
        let base = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&base);
        for file in [
            "luau/init.luau",
            "src/init.aly",
            "out/init.luau",
            "luwu/init.luwu",
            "README.md",
        ] {
            fs::create_dir_all(base.join(file).parent().unwrap()).unwrap();
            fs::write(base.join(file), "return {}").unwrap();
        }
        fs::write(base.join("ember.toml"), THREE_TARGETS).unwrap();
        base
    }

    #[test]
    fn the_target_flag_repeats() {
        use clap::Parser;
        let cli = crate::cli::Cli::try_parse_from([
            "embr",
            "publish",
            "--target",
            "roblox",
            "--target",
            "roblox-alloy",
        ])
        .unwrap();
        let Some(crate::cli::Commands::Publish(publish)) = cli.command else {
            panic!("publish parses as publish");
        };
        assert_eq!(publish.targets, ["roblox", "roblox-alloy"]);
    }

    #[test]
    fn targets_are_picked_by_id() {
        let manifest: Manifest = toml::from_str(THREE_TARGETS).unwrap();
        let pick = |selected: &[&str]| {
            let selected: Vec<String> = selected.iter().map(|id| id.to_string()).collect();
            select_targets(manifest.targets(), &selected)
        };

        assert_eq!(pick(&[]).unwrap(), ["roblox", "roblox-alloy", "luau-luwu"]);
        assert_eq!(pick(&["roblox-alloy"]).unwrap(), ["roblox-alloy"]);
        // manifest order, whatever order the flags came in
        assert_eq!(
            pick(&["luau-luwu", "roblox"]).unwrap(),
            ["roblox", "luau-luwu"]
        );
        let error = pick(&["roblox", "lune"]).unwrap_err().to_string();
        assert!(
            error.contains("'lune'") && error.contains("roblox, roblox-alloy, luau-luwu"),
            "{error}"
        );

        let bare: Manifest =
            toml::from_str("[package]\nname = \"acme/x\"\nversion = \"1.0.0\"\n").unwrap();
        assert!(matches!(
            select_targets(bare.targets(), &[]),
            Err(Error::ManifestInvalid(_))
        ));
    }

    #[test]
    fn each_target_packs_its_own_files_and_one_target_table() {
        let base = three_target_project("embr-test-publish-targets");
        let mut manifest = Manifest::load_from(&base.join("ember.toml")).unwrap();
        let expected = [
            ("roblox", vec!["ember.toml", "luau/init.luau"]),
            (
                "roblox-alloy",
                vec!["ember.toml", "out/init.luau", "src/init.aly"],
            ),
            ("luau-luwu", vec!["ember.toml", "luwu/init.luwu"]),
        ];

        for (target, (id, files)) in std::mem::take(&mut manifest.targets)
            .into_iter()
            .zip(expected)
        {
            assert_eq!(target.id(), id);
            manifest.targets = vec![target];
            let archive = pack::pack(&base, &manifest).unwrap();

            let mut unpacked = BTreeMap::new();
            let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive.as_slice()));
            for entry in tar.entries().unwrap() {
                let mut entry = entry.unwrap();
                let path = entry.path().unwrap().to_string_lossy().into_owned();
                let mut contents = String::new();
                std::io::Read::read_to_string(&mut entry, &mut contents).unwrap();
                unpacked.insert(path, contents);
            }
            assert_eq!(unpacked.keys().collect::<Vec<_>>(), files, "{id}");

            // a plain [target] table, which is all the registry accepts
            let packed = &unpacked["ember.toml"];
            assert!(
                packed.contains("[target]") && !packed.contains("[[target]]"),
                "{packed}"
            );
            let reparsed: Manifest = toml::from_str(packed).unwrap();
            assert_eq!(reparsed.targets().len(), 1);
            assert_eq!(reparsed.target().unwrap().id(), id);
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_failed_build_fails_only_the_targets_that_need_it() {
        let base = three_target_project("embr-test-publish-isolation");
        let mut manifest = Manifest::load_from(&base.join("ember.toml")).unwrap();
        let builds = BTreeMap::from([("alloy", Err("it exited with status 1".to_string()))]);

        for target in std::mem::take(&mut manifest.targets) {
            let id = target.id();
            manifest.targets = vec![target];
            let result = publish_target(
                &base,
                &manifest,
                &builds,
                "acme/multi@1.0.0",
                &PublishArgs {
                    dry_run: true,
                    targets: Vec::new(),
                    local: false,
                    channel: None,
                    notes: None,
                    json: false,
                    no_mirrors: false,
                    mirrors_only: false,
                },
                None,
                &mut None,
            );
            match id.as_str() {
                "roblox-alloy" => assert!(
                    matches!(
                        result,
                        Err(Error::LanguageBuild {
                            program: "alloy",
                            ..
                        })
                    ),
                    "{result:?}"
                ),
                _ => assert!(result.is_ok(), "{id}: {result:?}"),
            }
        }

        let _ = fs::remove_dir_all(&base);
    }

    /// .rbxm models ship byte for byte for the registry to scan, and an
    /// .rbxmx stops the publish before anything is packed or uploaded.
    #[test]
    fn binary_models_ship_and_xml_models_stop_the_publish() {
        let base = std::env::temp_dir().join("embr-test-publish-models");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("src/Models")).unwrap();
        fs::write(
            base.join("ember.toml"),
            "[package]\nname = \"acme/rock\"\nversion = \"1.0.0\"\n\n[target]\nenvironment = \"roblox\"\n",
        )
        .unwrap();
        fs::write(base.join("src/init.luau"), "return {}\n").unwrap();
        let model = b"<roblox!\x89\xff\r\n\x1a\n\0\0 binary";
        fs::write(base.join("src/Models/Rock.rbxm"), model).unwrap();
        let manifest = Manifest::load_from(&base.join("ember.toml")).unwrap();

        let archive = pack::pack(&base, &manifest).unwrap();
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive.as_slice()));
        let shipped = tar
            .entries()
            .unwrap()
            .map(|entry| entry.unwrap())
            .find(|entry| entry.path().unwrap().ends_with("Rock.rbxm"))
            .map(|mut entry| {
                let mut bytes = Vec::new();
                std::io::Read::read_to_end(&mut entry, &mut bytes).unwrap();
                bytes
            });
        assert_eq!(shipped.as_deref(), Some(&model[..]));

        fs::write(base.join("src/Models/Tree.rbxmx"), "<roblox/>").unwrap();
        let result = publish_target(
            &base,
            &manifest,
            &BTreeMap::new(),
            "acme/rock@1.0.0",
            &PublishArgs {
                dry_run: true,
                targets: Vec::new(),
                local: false,
                channel: None,
                notes: None,
                json: false,
                no_mirrors: false,
                mirrors_only: false,
            },
            None,
            &mut None,
        );
        let error = result.unwrap_err().to_string();
        assert!(
            error.starts_with("src/Models/Tree.rbxmx: XML models (.rbxmx) are not accepted"),
            "{error}"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn logos_are_small_pictures_that_exist() {
        let base = std::env::temp_dir().join("embr-test-publish-logo");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("assets")).unwrap();
        fs::write(base.join("assets/logo.png"), [0u8; 16]).unwrap();
        fs::write(base.join("assets/logo.GIF"), b"GIF89a").unwrap();
        fs::write(base.join("assets/logo.svg"), "<svg/>").unwrap();
        fs::write(
            base.join("assets/huge.webp"),
            vec![0u8; registry::MAX_LOGO_BYTES as usize + 1],
        )
        .unwrap();

        assert!(validate_logo(&base, None).is_ok());
        assert!(validate_logo(&base, Some("assets/logo.png")).is_ok());
        assert!(validate_logo(&base, Some("assets/logo.GIF")).is_ok());
        for (logo, says) in [
            ("assets/logo.svg", ".png, .jpg, .webp, or .gif"),
            ("assets/missing.png", "does not exist"),
            ("assets/huge.webp", "at most 512 KiB"),
        ] {
            let error = validate_logo(&base, Some(logo)).unwrap_err().to_string();
            assert!(error.contains(says), "{logo}: {error}");
        }

        let _ = fs::remove_dir_all(&base);
    }
}
