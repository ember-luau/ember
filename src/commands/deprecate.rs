use crate::commands::yank::{as_owner, mirrors_of, target_id};
use crate::error::Error;
use crate::net::{mirror as mirror_net, registry};
use crate::project::manifest::split_package_name;
use crate::registry::mirror;
use crate::ui;
use clap::Args;

/// The registry's cap on a deprecation reason.
const MAX_REASON_CHARS: usize = 300;

#[derive(Args, Debug)]
pub struct DeprecateArgs {
    /// The package, as scope/name, or one version, as scope/name@version
    pub package: String,
    /// Why, and what to use instead. Needed unless --undo
    pub reason: Option<String>,
    /// Deprecate only this target of the version, such as `roblox` or `roblox-alloy`
    #[arg(long, value_name = "ID")]
    pub target: Option<String>,
    /// The Luau target of this environment, the spelling before --target
    #[arg(long, value_name = "ENV", hide = true, conflicts_with = "target")]
    pub environment: Option<String>,
    /// The package to use instead, as scope/name; for a whole package only
    #[arg(long = "use", alias = "replacement", value_name = "PACKAGE")]
    pub replacement: Option<String>,
    /// Remove the deprecation
    #[arg(long, conflicts_with = "replacement")]
    pub undo: bool,
}

/** marks a package, or one version of it, as deprecated, pesde's way. it
still installs, and every resolve that picks it prints the reason. */
pub fn run(args: DeprecateArgs) -> Result<(), Error> {
    let (name, version) = match args.package.split_once('@') {
        Some((name, version)) => (name, Some(semver::Version::parse(version)?)),
        None => (args.package.as_str(), None),
    };
    split_package_name(name)?;
    let target = target_id(args.target, args.environment.as_deref())?;
    if target.is_some() && version.is_none() {
        return Err(Error::DeprecateArgs(
            "--target narrows one version; write the package as scope/name@version",
        ));
    }
    let replacement = args
        .replacement
        .as_deref()
        .map(str::trim)
        .map(str::to_lowercase);
    if let Some(replacement) = &replacement {
        if version.is_some() {
            return Err(Error::DeprecateArgs(
                "--use names a package for the whole package; leave out the @version",
            ));
        }
        split_package_name(replacement)?;
    }
    let reason = match (args.undo, args.reason.as_deref().map(str::trim)) {
        (true, _) => None,
        (false, Some(reason)) if !reason.is_empty() => {
            if reason.chars().count() > MAX_REASON_CHARS {
                return Err(Error::DeprecateArgs(
                    "the reason is longer than the registry's 300 characters",
                ));
            }
            Some(reason)
        }
        (false, _) => {
            return Err(Error::DeprecateArgs(
                "say why, and what to use instead: embr deprecate scope/name \"<reason>\"",
            ));
        }
    };

    as_owner(|token| {
        ui::with_spinner("Contacting the registry", || {
            let version = version.as_ref();
            let replacement = replacement.as_deref();
            registry::deprecate(token, name, version, target.as_deref(), reason, replacement)
        })
    })?;

    let what = match (&version, &target) {
        (Some(version), Some(target)) => format!("{name}@{version} ({target})"),
        (Some(version), None) => format!("{name}@{version}"),
        (None, _) => name.to_string(),
    };
    if args.undo {
        ui::print_success(&format!("{what} is no longer deprecated"));
    } else {
        ui::print_success(&format!("Deprecated {what}"));
        match &replacement {
            Some(replacement) => println!(
                "It still installs. Each install prints the reason and says to use {replacement}."
            ),
            None => println!("It still installs. Each install prints the reason."),
        }
    }

    // Ember has the change by now, so a mirror that fails is the error of the run
    let (_, registries) = mirrors_of(name)?;
    for registry in &registries {
        let key = registry.kind.key();
        if registry.kind == mirror::Kind::Wally {
            if !args.undo {
                println!("Wally has no deprecation, so {name} stays there as it is");
            }
            continue;
        }
        if version.is_some() {
            println!("{key} deprecates a whole package only, so {what} stays there as it is");
            continue;
        }
        let said = match (reason, &replacement) {
            (Some(reason), Some(replacement)) => Some(format!("{reason} Use {replacement}.")),
            (Some(reason), None) => Some(reason.to_string()),
            (None, _) => None,
        };
        let token = mirror_net::token(registry)?;
        let changed = ui::with_spinner(&format!("Contacting {key}"), || {
            mirror_net::deprecate(registry, &token, said.as_deref())
        })?;
        let there = format!("{} on {key}", registry.name);
        match (changed, args.undo) {
            (true, false) => ui::print_success(&format!("Deprecated {there}")),
            (true, true) => ui::print_success(&format!("{there} is no longer deprecated")),
            (false, _) => println!("{there} was so already"),
        }
    }
    Ok(())
}
