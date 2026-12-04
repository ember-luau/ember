/*! an extracted package on disk, entry point, target environment, and the link
file pointing at it. the reading half of install, no downloads here. has to
understand foreign manifests, pesde.toml, wally.toml, Rojo project files, since
that's all a published package carries. */

use crate::error::Error;
use crate::project::manifest::{Environment, LEGACY_MANIFEST_FILE, MANIFEST_FILE, RequireStyle};
use crate::project::rojo::{PACKAGES_DIR, PROJECT_FILE};
use crate::project::{luwu, requires};
use full_moon::ast::luau::{ExportedTypeDeclaration, ExportedTypeFunction};
use full_moon::visitors::Visitor;
use std::fs;
use std::path::{Path, PathBuf};

/// what the link file calls the package it wraps. a package binding of the same name loses its imports rather than shadow this.
const MODULE_BINDING: &str = "module";

/** the names embr's own manifest goes by, current one first. a package
published before the ember rename ships lpm.toml, and no republish reaches the
versions already on the registry, so every reader here accepts both. chief/core
and the rest of the chief scope are in that state today: read only ember.toml
and they declare no entry point, no environment and no dependencies, so their
nested links never get written and their requires land on nothing. */
const OWN_MANIFESTS: [&str; 2] = [MANIFEST_FILE, LEGACY_MANIFEST_FILE];

/// string at `keys` in the package's own manifest, under whichever name it ships.
fn own_manifest_string(dir: &Path, keys: &[&str]) -> Option<String> {
    OWN_MANIFESTS
        .into_iter()
        .find_map(|file| toml_string(dir, file, keys))
}

/** what a link file has to restate about one module: its exported types, the
modules those types reach through, and the aliases that make the reaching
legal. for a collection, the modules it gathers instead. */
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Exports {
    /// `export type X<T> = module.X<T>` lines, in source order.
    pub types: Vec<String>,
    /// `(binding, package-root-relative module path)` for each module the lines name, first use first.
    pub imports: Vec<(String, String)>,
    /// `type __ember_X_T = Types.Default` lines, one per generic default that had to be hoisted.
    pub aliases: Vec<String>,
    /// the members of a collection, see [`collection_members`]. empty for a package with an entry module.
    pub members: Vec<String>,
    /// true = a collection requires each member on its first read, false = all at once. see [`collection_contents`].
    pub lazy: bool,
    /// the enabled file features that the link file joins to this module, see [`feature_parts`].
    pub features: Vec<FeaturePart>,
}

/** one enabled file feature in a link file. its types come through its
own binding, so two parts never share a name in the link file. */
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeaturePart {
    /// the feature's name, which the load error names.
    pub name: String,
    /// the local that holds the entry module, `feature_traits`.
    pub binding: String,
    /// the entry module, package-root-relative like an entry point.
    pub entry: String,
    /// what to restate about the entry, written against `binding`.
    pub exports: Exports,
    /** false when the entry ends in `return nil` or returns nothing, as an
    Alloy module with no exports does. such a part adds no fields, and its
    type stays out of the intersection, where `nil` would leave no type. */
    pub returns_value: bool,
}

/** body of a generated link file. requires the stored package and restates its
exported types, e.g.

```luau
local module = require("./.ember/scope_pkg/lib")
local Types = require("./.ember/scope_pkg/lib/Types")
type __ember_Result_E = Types.Default
export type Result<T, E = __ember_Result_E> = module.Result<T, E>
return module
```

the require and the alias only appear when a default needs them, see
[`exported_types`]. no exported types at all = the compact
`return require(...)` form. */
pub fn link_contents(folder: &str, entry: &str, exports: &Exports) -> String {
    link_contents_at(
        &format!("./.ember/{folder}"),
        entry,
        exports,
        RequireStyle::String,
    )
}

/** like [`link_contents`] but rooted anywhere. workspace members link straight
to their source, like `../../packages/core` + `src`, instead of an extracted
copy under `.ember/`. `root` is the package, `entry` the module inside it, kept
apart because imports are relative to the package, not to the module.
`style` writes each require as a string or as a Roblox instance chain. */
pub fn link_contents_at(root: &str, entry: &str, exports: &Exports, style: RequireStyle) -> String {
    let require = |path: &str| match style {
        RequireStyle::String => format!("require(\"{path}\")"),
        RequireStyle::Instance => format!("require({})", requires::instance_chain(path)),
    };
    // empty entry = the package root itself is the module, a root init file
    let module_path = if entry.is_empty() {
        root.to_string()
    } else {
        format!("{root}/{entry}")
    };
    if !exports.members.is_empty() {
        return collection_contents(&module_path, exports, require);
    }
    if exports.types.is_empty() && exports.features.is_empty() {
        return format!("return {}\n", require(&module_path));
    }

    let mut contents = format!("local {MODULE_BINDING} = {}\n", require(&module_path));
    for part in &exports.features {
        contents.push_str(&format!(
            "local {} = {}\n",
            part.binding,
            require(&format!("{root}/{}", part.entry))
        ));
    }
    restate(&mut contents, root, exports, &require);
    for part in &exports.features {
        restate(&mut contents, root, &part.exports, &require);
    }
    if exports.features.is_empty() {
        contents.push_str("return module\n");
    } else {
        contents.push_str(&merge_contents(&exports.features));
    }
    contents
}

/// the imports, aliases and type lines of one module of a link file.
fn restate(
    contents: &mut String,
    root: &str,
    exports: &Exports,
    require: &impl Fn(&str) -> String,
) {
    /* the aliases below name these the way the source did, so the bindings
    have to exist here too, pointing at the same modules through the link
    file's own path */
    for (name, path) in &exports.imports {
        contents.push_str(&format!(
            "local {name} = {}\n",
            require(&format!("{root}/{path}"))
        ));
    }
    for line in exports.aliases.iter().chain(&exports.types) {
        contents.push_str(line);
        contents.push('\n');
    }
}

/** the end of a link file that joins file features: one new table with
the fields of the main module and of each feature entry, typed as the
intersection of their types. a part that returns nil adds nothing: a
feature can plug itself into the core when it loads. Lune's require gives
`true` for such a module, as Lua's does, so `true` adds nothing too. a
key that two parts
return, or a part that returns a value that is no table, is an error at
load, since only the running code knows every key. the new table keeps the
main module's metatable, so a callable module stays callable. */
fn merge_contents(parts: &[FeaturePart]) -> String {
    let mut listed = vec![format!("{{ \"the main module\", {MODULE_BINDING} }}")];
    let mut typed = vec![format!("typeof({MODULE_BINDING})")];
    for part in parts {
        listed.push(format!("{{ \"feature {}\", {} }}", part.name, part.binding));
        if part.returns_value {
            typed.push(format!("typeof({})", part.binding));
        }
    }
    format!(
        "
local parts: {{ {{ any }} }} = {{ {} }}
local merged: {{ [any]: any }} = {{}}
local owners: {{ [any]: string }} = {{}}
for _, part in parts do
\tlocal from: string, value: any = part[1], part[2]
\tif value == nil or value == true then
\t\tcontinue
\tend
\tif type(value) ~= \"table\" then
\t\terror(from .. \" returns a \" .. type(value) .. \", so the link file cannot merge it\")
\tend
\tfor key, field in pairs(value) do
\t\tif owners[key] ~= nil then
\t\t\terror(owners[key] .. \" and \" .. from .. \" both return the key \" .. tostring(key))
\t\tend
\t\towners[key] = from
\t\tmerged[key] = field
\tend
end
local meta = getmetatable({MODULE_BINDING} :: any)
if type(meta) == \"table\" then
\tsetmetatable(merged, meta)
end
return (merged :: any) :: {}
",
        listed.join(", "),
        typed.join(" & ")
    )
}

/** the enabled file features of the package at `dir`, as link-file parts
in name order. `main` is what the link file restates about the main
module. a type that `main` or an earlier part exports already stays out,
since Luau refuses a second `export type` of one name, and `warn` says so.
`name` is the package, for the warnings. */
pub fn feature_parts(
    dir: &Path,
    enabled: &[String],
    main: &Exports,
    name: &str,
    warn: &mut impl FnMut(String),
) -> Vec<FeaturePart> {
    let mut taken: Vec<String> = main
        .types
        .iter()
        .map(|line| type_name(line).to_string())
        .collect();
    let mut bindings: Vec<String> = Vec::new();
    let mut parts = Vec::new();
    for (feature, owned) in file_features(dir) {
        if !enabled.contains(&feature) {
            continue;
        }
        let entry = normalize_entry(&owned.entry);
        let Some(source) = entry_luau_source(dir, &entry) else {
            warn(format!(
                "warning: feature {feature} of {name} has no module at {}; the link file leaves it out",
                owned.entry
            ));
            continue;
        };
        let mut binding = format!("feature_{}", feature.replace('-', "_"));
        while bindings.contains(&binding) {
            binding.push('_');
        }
        bindings.push(binding.clone());
        let frame = RequireFrame::of(dir, &entry);
        let exports = exported_types(&source, &frame).unwrap_or_else(|| {
            warn(format!(
                "warning: could not parse the entry of feature {feature} of {name}; its types are not re-exported"
            ));
            Exports::default()
        });
        let mut exports = rebound(exports, &binding);
        let (kept, dropped): (Vec<String>, Vec<String>) = exports
            .types
            .into_iter()
            .partition(|line| !taken.iter().any(|known| known == type_name(line)));
        for line in &dropped {
            let shown = type_name(line);
            warn(format!(
                "warning: feature {feature} of {name} exports the type {shown}, which an earlier part exports too; the link file keeps the first"
            ));
            let alias = format!("type __ember_{shown}_");
            exports.aliases.retain(|line| !line.starts_with(&alias));
        }
        taken.extend(kept.iter().map(|line| type_name(line).to_string()));
        exports.types = kept;
        parts.push(FeaturePart {
            name: feature,
            binding,
            entry,
            exports,
            returns_value: on_parse_thread(&source, returns_value).unwrap_or(true),
        });
    }
    parts
}

/// `Point` of `export type Point<T> = module.Point<T>`.
fn type_name(line: &str) -> &str {
    line.trim_start_matches("export type ")
        .split(['<', ' '])
        .next()
        .unwrap_or_default()
}

/** `exports` written against `binding` in place of `module`. its imports
get the binding as a prefix, so two parts that both bind `Types` do not
shadow each other. */
fn rebound(exports: Exports, binding: &str) -> Exports {
    let renamed = |line: &str| {
        exports
            .imports
            .iter()
            .fold(line.to_string(), |line, (import, _)| {
                rename_module(&line, import, &format!("{binding}_{import}"))
            })
    };
    Exports {
        // a type line names `module` once, on its right side
        types: exports
            .types
            .iter()
            .map(
                |line| match line.rsplit_once(&format!(" = {MODULE_BINDING}.")) {
                    Some((left, right)) => format!("{left} = {binding}.{right}"),
                    None => line.clone(),
                },
            )
            .collect(),
        aliases: exports.aliases.iter().map(|line| renamed(line)).collect(),
        imports: exports
            .imports
            .iter()
            .map(|(import, path)| (format!("{binding}_{import}"), path.clone()))
            .collect(),
        ..Exports::default()
    }
}

/// `text` with each `old.` that starts a name written as `new.`.
fn rename_module(text: &str, old: &str, new: &str) -> String {
    let needle = format!("{old}.");
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(&needle) {
        let (before, after) = rest.split_at(at);
        let starts_name = before
            .chars()
            .last()
            .or_else(|| out.chars().last())
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '.'));
        out.push_str(before);
        out.push_str(if starts_name { new } else { old });
        out.push('.');
        rest = &after[needle.len()..];
    }
    out.push_str(rest);
    out
}

/** body of a link file for a collection, a package with no entry module. it
returns one field per member and exports a `Modules` type, so the checker
knows each field. a lazy collection requires a member on its first read, e.g.

```luau
local loaders: { [string]: () -> any } = {
    Signal = function()
        return require("./.ember/scope_utils/src/Signal")
    end,
}

export type Modules = {
    Signal: typeof(require("./.ember/scope_utils/src/Signal")),
}

return (setmetatable({}, { __index = ... }) :: any) :: Modules
```

each require keeps a literal path, so bundlers and the checker can follow
it. a member that yields while it loads fails here, because a metamethod
cannot yield. an eager collection is a plain table of requires, and its
`Modules` is `typeof` that table. */
fn collection_contents(
    folder: &str,
    exports: &Exports,
    require: impl Fn(&str) -> String,
) -> String {
    let members: Vec<(String, String)> = exports
        .members
        .iter()
        .map(|name| {
            let key = if requires::is_identifier(name) {
                name.clone()
            } else {
                format!("[\"{name}\"]")
            };
            (key, require(&format!("{folder}/{name}")))
        })
        .collect();

    if !exports.lazy {
        let mut contents = String::from("local modules = {\n");
        for (key, require) in &members {
            contents.push_str(&format!("\t{key} = {require},\n"));
        }
        contents.push_str("}\n\nexport type Modules = typeof(modules)\n\nreturn modules\n");
        return contents;
    }

    let mut contents = String::from("local loaders: { [string]: () -> any } = {\n");
    for (key, require) in &members {
        contents.push_str(&format!(
            "\t{key} = function()\n\t\treturn {require}\n\tend,\n"
        ));
    }
    contents.push_str("}\n\nexport type Modules = {\n");
    for (key, require) in &members {
        contents.push_str(&format!("\t{key}: typeof({require}),\n"));
    }
    contents.push_str(
        "}

return (setmetatable({}, {
\t__index = function(modules: any, name: string)
\t\tlocal load = loaders[name]
\t\tif load == nil then
\t\t\terror(\"no module \" .. tostring(name) .. \" in this collection\", 2)
\t\tend
\t\tlocal value = load()
\t\trawset(modules, name, value)
\t\treturn value
\tend,
}) :: any) :: Modules
",
    );
    contents
}

/** the two frames Luau's require-by-string gives a module, so a require in the
entry source can be pointed at from somewhere else.

an init file IS its folder: `./` from `src/init.luau` means a sibling of `src`,
which is the package root, while `@self/` means one of its children, `src/X`.
a plain `lib.luau` has both frames at the folder it sits in. same rule
`requires::parse_chain` renders instance chains with, read the other way. */
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequireFrame {
    /// what `@self/` resolves against, package-root-relative.
    own: String,
    /// what `./` and `../` resolve against. None when that frame sits above the package, where nothing is ours to point at.
    siblings: Option<String>,
}

impl RequireFrame {
    /// the frames of `entry` in the package at `dir`, read from which file the entry actually resolves to.
    pub fn of(dir: &Path, entry: &str) -> Self {
        let is_init = entry_source(dir, entry)
            .and_then(|path| Some(path.file_stem()?.to_str()? == "init"))
            .unwrap_or(false);
        if is_init {
            Self::init(entry)
        } else {
            Self::file(&parent_dir(entry))
        }
    }

    /// frames of an `init` file, which stands for the folder it sits in: `src` for `src/init.luau`.
    pub fn init(folder: &str) -> Self {
        RequireFrame {
            own: folder.to_string(),
            // a root init's siblings are outside the package
            siblings: (!folder.is_empty()).then(|| parent_dir(folder)),
        }
    }

    /// frames of a plain file, both the folder it sits in.
    pub fn file(folder: &str) -> Self {
        RequireFrame {
            own: folder.to_string(),
            siblings: Some(folder.to_string()),
        }
    }
}

/// the folder part of a package-root-relative path, empty at the root.
fn parent_dir(path: &str) -> String {
    path.rsplit_once('/')
        .map(|(dir, _)| dir.to_string())
        .unwrap_or_default()
}

/** where a require in the entry source points, as a package-root-relative
module path.

None for everything the link file can't reach: a named `@alias/` needs the
package's own .luaurc, an instance require isn't a path at all, and a `../`
chain that climbs out of the package has nothing on the other side. */
pub(super) fn resolve_import(raw: &str, frame: &RequireFrame) -> Option<String> {
    let (base, rest) = if let Some(rest) = raw.strip_prefix("@self/") {
        (frame.own.as_str(), rest)
    } else if raw.starts_with("./") || raw.starts_with("../") {
        (frame.siblings.as_deref()?, raw)
    } else {
        return None;
    };

    let mut parts: Vec<&str> = base.split('/').filter(|part| !part.is_empty()).collect();
    for part in rest.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            name => parts.push(name),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/** whether `entry` names a place inside its package: ordinary path parts
only, so no `..`, no root and no drive. a package states its own entry, and
install reads the file there and writes it back when it rewrites requires.
`main = "../../../src/x"` named a file of the project before this. the empty
entry is the root of the package. */
pub fn entry_stays_inside(entry: &str) -> bool {
    !entry.contains(['\\', ':'])
        && Path::new(entry)
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
}

/// the file an extensionless entry resolves to, Luau string-require style, `<entry>.luau`, `<entry>.lua`, `<entry>.luwu`, then the folder's init file. empty entry = the root's own init. None for an entry outside the package, see [`entry_stays_inside`].
pub fn entry_source(dir: &Path, entry: &str) -> Option<PathBuf> {
    if !entry_stays_inside(entry) {
        return None;
    }
    let candidates = if entry.is_empty() {
        vec![
            "init.luau".to_string(),
            "init.lua".to_string(),
            "init.luwu".to_string(),
        ]
    } else {
        vec![
            format!("{entry}.luau"),
            format!("{entry}.lua"),
            format!("{entry}.luwu"),
            format!("{entry}/init.luau"),
            format!("{entry}/init.lua"),
            format!("{entry}/init.luwu"),
        ]
    };
    candidates
        .into_iter()
        .map(|candidate| dir.join(candidate))
        .find(|path| path.is_file())
}

/** the entry's source for the type parse. full_moon reads Luau only, so a
`.luwu` entry gives its Luau stand-in, see [`luwu`]. a default that full_moon
can't read costs that default only, not every type in the package. */
pub fn entry_luau_source(dir: &Path, entry: &str) -> Option<String> {
    let path = entry_source(dir, entry)?;
    let source = fs::read_to_string(&path).ok()?;
    if path.extension().is_none_or(|ext| ext != "luwu") {
        return Some(source);
    }
    let frame = RequireFrame::of(dir, entry);
    let stand_in = luwu::stand_in(dir, &source, &frame, true);
    if exported_types(&stand_in, &frame).is_some() {
        return Some(stand_in);
    }
    Some(luwu::stand_in(dir, &source, &frame, false))
}

/// full_moon recurses per nesting level, so deep sources need serious stack. parsing gets its own thread with this much.
const PARSE_STACK_BYTES: usize = 64 * 1024 * 1024;

/** sources nested deeper than this are refused without parsing. a stack overflow
can't be caught, it aborts the whole process, so the ceiling must be enforced
before full_moon ever runs. real Luau tops out around depth ~50, this is 10x that. */
const MAX_NESTING_DEPTH: usize = 500;

/** `export type` re-export lines for a link file. Luau type exports are lexical,
they don't flow through `return require(...)`, so the link file must restate each
one as `export type X<T> = module.X<T>`, same scheme as pesde's linker. the
declaration side keeps generic defaults, the use side drops them. exported type
functions re-export the same way with their parameters as generics, parameterless
ones have no type-declaration equivalent and get skipped.

a kept default is copied verbatim, so whatever it names has to exist in the link
file too. a package that keeps its types in a second module, `export type
Signal<S = Types.Default>` over `local Types = require("@self/Types")`, needs
that require restated as well, which is what `frame` is for and what
[`Exports::imports`] carries. defaults naming something the link file can't
reach are dropped instead, leaving the parameter, since a type that needs its
argument spelled out beats one whose default is undefined.

None = source couldn't be parsed, invalid, absurdly nested, or a parser panic.
caller decides how loudly to say so. */
pub fn exported_types(source: &str, frame: &RequireFrame) -> Option<Exports> {
    let frame = frame.clone();
    on_parse_thread(source, move |source| extract_types(source, &frame))
}

/// runs `parse` on `source` on a thread with [`PARSE_STACK_BYTES`]. None = too deeply nested, or what `parse` gives.
fn on_parse_thread<T: Send + 'static>(
    source: &str,
    parse: impl FnOnce(&str) -> Option<T> + Send + 'static,
) -> Option<T> {
    if bracket_depth(source) > MAX_NESTING_DEPTH {
        return None;
    }
    let source = source.to_string();
    std::thread::Builder::new()
        .name("luau-parse".to_string())
        .stack_size(PARSE_STACK_BYTES)
        .spawn(move || parse(&source))
        .ok()?
        .join()
        .ok()? // full_moon panic reads as "couldn't parse"
}

/** the Alloy side of a link file, for an Alloy package in an Alloy project.
Alloy reads an import through the `.luau` link file as plain Luau: a struct
is a table, and an enum has no variants to `match` on. Alloy resolves `.aly`
before `.luau`, so this barrel goes beside the link file and passes on the
names from the package's Alloy entry. Luau requires still find the `.luau`
link file.

```alloy
export { Point, Shape, area } from "./.ember/scope_pkg/src"
```

`dir` is the package on disk, `root` the same folder as the link file
requires it, and `entry` the built module. Alloy has no `export *`, so the
names come from what the built module returns and the types it exports.
each enabled file feature in `exports` adds one line for its own entry,
without the names that an earlier line passes on. None = no Alloy source
for the entry, or nothing to pass on. */
pub fn alloy_link_contents(
    dir: &Path,
    root: &str,
    entry: &str,
    exports: &Exports,
) -> Option<String> {
    let mut taken = Vec::new();
    let mut contents = alloy_line(dir, root, entry, exports, &mut taken)?;
    for part in &exports.features {
        if let Some(line) = alloy_line(dir, root, &part.entry, &part.exports, &mut taken) {
            contents.push_str(&line);
        }
    }
    (!contents.is_empty()).then_some(contents)
}

/** the `export { ... } from` line of one built module, without the names
in `taken`, which it then adds to. None = no Alloy source for `entry`. */
fn alloy_line(
    dir: &Path,
    root: &str,
    entry: &str,
    exports: &Exports,
    taken: &mut Vec<String>,
) -> Option<String> {
    let folder = |key: &str, default: &str| {
        toml_string(dir, "alloy.toml", &["build", key])
            .unwrap_or_else(|| default.to_string())
            .trim_start_matches("./")
            .trim_end_matches('/')
            .to_string()
    };
    // `out` mirrors the tree under `in`, so `build/lib` was built from `src/lib`
    let (input, output) = (folder("in", "src"), folder("out", "build"));
    let rest = entry.strip_prefix(output.as_str())?;
    if !rest.is_empty() && !rest.starts_with('/') {
        return None;
    }
    let module = format!("{input}{rest}");
    // `[build] in` is the package's own text, and it lands in a quoted path of the barrel
    if !entry_stays_inside(&module) || module.contains(['"', '\n', '\r']) {
        return None;
    }
    let has_source = ["aly", "alx"].iter().any(|ext| {
        dir.join(format!("{module}.{ext}")).is_file()
            || dir.join(&module).join(format!("init.{ext}")).is_file()
    });
    if !has_source {
        return None;
    }

    let built = fs::read_to_string(entry_source(dir, entry)?).ok()?;
    let mut names = on_parse_thread(&built, returned_keys).unwrap_or_default();
    for line in &exports.types {
        let name = type_name(line);
        if !names.iter().any(|known| known == name) {
            names.push(name.to_string());
        }
    }
    // `default` takes `export default`, which an `export { }` list can't name
    names.retain(|name| !name.is_empty() && name != "default" && !taken.contains(name));
    taken.extend(names.iter().cloned());
    Some(if names.is_empty() {
        String::new()
    } else {
        format!(
            "export {{ {} }} from \"{root}/{module}\"\n",
            names.join(", ")
        )
    })
}

/** whether `source` ends in a return of a value. no `return`, a bare
`return` and `return nil` give false. None = the source does not parse. */
fn returns_value(source: &str) -> Option<bool> {
    use full_moon::ast::{Expression, LastStmt};

    let ast = full_moon::parse(source).ok()?;
    let Some(LastStmt::Return(statement)) = ast.nodes().last_stmt() else {
        return Some(false);
    };
    let mut returned = statement.returns().iter();
    Some(match (returned.next(), returned.next()) {
        (None, _) => false,
        (Some(Expression::Symbol(symbol)), None) => trimmed(symbol) != "nil",
        _ => true,
    })
}

/// the keys of the table that the module returns last, `Point` in `return { Point = Point }`.
fn returned_keys(source: &str) -> Option<Vec<String>> {
    use full_moon::ast::{Expression, Field, LastStmt};

    let ast = full_moon::parse(source).ok()?;
    let Some(LastStmt::Return(statement)) = ast.nodes().last_stmt() else {
        return None;
    };
    let Some(Expression::TableConstructor(table)) = statement.returns().iter().next() else {
        return None;
    };
    Some(
        table
            .fields()
            .iter()
            .filter_map(|field| match field {
                Field::NameKey { key, .. } => Some(trimmed(key)),
                _ => None,
            })
            .collect(),
    )
}

/** deepest `(){}[]` nesting in `source`. cheap over-approximation of the parser's
recursion depth. brackets inside strings/comments count too, which only ever
refuses more, never less. */
fn bracket_depth(source: &str) -> usize {
    let mut depth = 0usize;
    let mut deepest = 0;
    for byte in source.bytes() {
        match byte {
            b'(' | b'{' | b'[' => {
                depth += 1;
                deepest = deepest.max(depth);
            }
            b')' | b'}' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    deepest
}

fn extract_types(source: &str, frame: &RequireFrame) -> Option<Exports> {
    let ast = full_moon::parse(source).ok()?;
    let mut visitor = SourceVisitor::default();
    visitor.visit_ast(&ast);
    Some(visitor.into_exports(frame))
}

/// one exported type, kept whole until the whole source has been read: whether a default survives depends on declarations further down.
struct Export {
    name: String,
    generics: Vec<Generic>,
}

struct Generic {
    /// `T`, or `T...` for a pack. what the use side spells either way.
    parameter: String,
    default: Option<Default>,
}

/// a generic's `= <type>`, with what that type reaches for.
struct Default {
    /// the type itself, right of the `=`.
    body: String,
    /// modules indexed for a type, `Types` in `Types.Default`.
    modules: Vec<String>,
    /// type names used bare, `Default` in `type X = Default`.
    names: Vec<String>,
}

/// everything one source says that bears on its re-export lines.
#[derive(Default)]
struct SourceVisitor {
    /// `local X = require("...")` and its `const` twin, in source order.
    requires: Vec<(String, String)>,
    /// every type the source declares, exported or not.
    declared: Vec<String>,
    /// the exported subset, the ones the link file restates.
    exported: Vec<String>,
    exports: Vec<Export>,
}

impl Visitor for SourceVisitor {
    fn visit_local_assignment(&mut self, node: &full_moon::ast::LocalAssignment) {
        self.bind(node.names(), node.expressions());
    }

    fn visit_const_assignment(&mut self, node: &full_moon::ast::luau::ConstAssignment) {
        self.bind(node.names(), node.expressions());
    }

    /// fires for exported declarations too, so this sees every type the source declares.
    fn visit_type_declaration(&mut self, node: &full_moon::ast::luau::TypeDeclaration) {
        self.declared.push(trimmed(node.type_name()));
    }

    fn visit_type_function(&mut self, node: &full_moon::ast::luau::TypeFunction) {
        self.declared.push(trimmed(node.function_name()));
    }

    fn visit_exported_type_declaration(&mut self, node: &ExportedTypeDeclaration) {
        let declaration = node.type_declaration();
        let name = trimmed(declaration.type_name());
        self.exported.push(name.clone());

        let mut generics = Vec::new();
        if let Some(declared) = declaration.generics() {
            for generic in declared.generics() {
                generics.push(Generic {
                    parameter: trimmed(generic.parameter()),
                    default: generic.default_type().map(|default| Default {
                        body: trimmed(default),
                        modules: referenced_modules(default),
                        names: referenced_names(default),
                    }),
                });
            }
        }
        self.exports.push(Export { name, generics });
    }

    fn visit_exported_type_function(&mut self, node: &ExportedTypeFunction) {
        let function = node.type_function();
        let name = trimmed(function.function_name());
        self.exported.push(name.clone());

        /* parameters are values here, `ty: type`, not type expressions, so
        they carry nothing that could need a module of its own */
        let generics = function
            .function_body()
            .parameters()
            .iter()
            .map(|parameter| Generic {
                parameter: trimmed(parameter),
                default: None,
            })
            .collect::<Vec<_>>();
        if generics.is_empty() {
            return; // no parameters, no type-declaration equivalent
        }
        self.exports.push(Export { name, generics });
    }
}

impl SourceVisitor {
    /// records `X = require("path")` pairs, positionally, ignoring every other binding.
    fn bind(
        &mut self,
        names: &full_moon::ast::punctuated::Punctuated<full_moon::tokenizer::TokenReference>,
        expressions: &full_moon::ast::punctuated::Punctuated<full_moon::ast::Expression>,
    ) {
        for (name, expression) in names.iter().zip(expressions.iter()) {
            if let Some(path) = required_path(expression) {
                self.requires.push((trimmed(name), path));
            }
        }
    }

    fn into_exports(self, frame: &RequireFrame) -> Exports {
        let mut exports = Exports::default();
        for export in &self.exports {
            let mut declared = Vec::new();
            let mut used = Vec::new();
            for generic in &export.generics {
                used.push(generic.parameter.clone());
                declared.push(self.restate(export, generic, frame, &mut exports));
            }
            /* Luau wants the defaults last, so a dropped default drops each
            one before it too. `<T = string, U>` is a parse error */
            if let Some(bare) = declared
                .iter()
                .zip(&used)
                .rposition(|(line, name)| line == name)
            {
                declared[..bare].clone_from_slice(&used[..bare]);
            }
            exports.types.push(reexport(&export.name, &declared, &used));
        }
        exports
    }

    /** how one generic parameter is declared in the link file: `T`, `T = string`,
    or `T = <alias>` with the alias and its import recorded in `exports`. */
    fn restate(
        &self,
        export: &Export,
        generic: &Generic,
        frame: &RequireFrame,
        exports: &mut Exports,
    ) -> String {
        let parameter = &generic.parameter;
        let Some(default) = &generic.default else {
            return parameter.clone();
        };
        let Some(imports) = self.reachable(default, frame) else {
            // nothing here can point at what the default names, keep the parameter alone
            return parameter.clone();
        };
        if imports.is_empty() {
            return format!("{parameter} = {}", default.body);
        }

        /* Luau rejects a dotted type in default position outright, `<S =
        Types.Default>` is "Unknown type 'Types.Default'" however the module is
        bound, while a plain alias in the same spot resolves. so a default that
        goes through a module gets hoisted into one and named instead. */
        if hoisting_would_escape(export, generic, default) {
            return parameter.clone();
        }
        let alias = format!("__ember_{}_{}", export.name, parameter);
        exports
            .aliases
            .push(format!("type {alias} = {}", default.body));
        for import in imports {
            if !exports.imports.contains(&import) {
                exports.imports.push(import);
            }
        }
        format!("{parameter} = {alias}")
    }

    /** the imports a default needs before the link file can restate it, or
    None when something it names can't be reached from there at all. */
    fn reachable(&self, default: &Default, frame: &RequireFrame) -> Option<Vec<(String, String)>> {
        /* a name the source declares privately exists nowhere else. one it
        exports is restated in the link file, and anything it never declared
        is a built-in or one of this declaration's own parameters */
        if default
            .names
            .iter()
            .any(|name| self.declared.contains(name) && !self.exported.contains(name))
        {
            return None;
        }

        default
            .modules
            .iter()
            .map(|module| {
                if module == MODULE_BINDING {
                    return None; // would shadow the link file's own binding
                }
                let (_, raw) = self.requires.iter().find(|(name, _)| name == module)?;
                Some((module.clone(), resolve_import(raw, frame)?))
            })
            .collect()
    }
}

/** whether hoisting a default out of its declaration would leave something
behind. an alias sits at file scope, so one naming the declaration's own
parameters, `<T, U = Types.Of<T>>`, can't go there, and a pack default like
`...any` isn't a type an alias can hold at all. */
fn hoisting_would_escape(export: &Export, generic: &Generic, default: &Default) -> bool {
    generic.parameter.ends_with("...")
        || export.generics.iter().any(|other| {
            // a pack reads as `T` where it's used, `T...` where it's declared
            default
                .names
                .iter()
                .any(|name| name == other.parameter.trim_end_matches("..."))
        })
}

/// the string a `require("path")` call was given, for the plain call shapes. None for anything else, including instance requires.
fn required_path(expression: &full_moon::ast::Expression) -> Option<String> {
    use full_moon::ast::{Call, Expression, FunctionArgs, Prefix, Suffix};

    let Expression::FunctionCall(call) = expression else {
        return None;
    };
    let Prefix::Name(name) = call.prefix() else {
        return None;
    };
    if trimmed(name) != "require" {
        return None;
    }

    let mut suffixes = call.suffixes();
    let Some(Suffix::Call(Call::AnonymousCall(arguments))) = suffixes.next() else {
        return None;
    };
    // require("x").y is a value, not the module
    if suffixes.next().is_some() {
        return None;
    }

    let literal = match arguments {
        FunctionArgs::String(literal) => literal,
        FunctionArgs::Parentheses { arguments, .. } => {
            match arguments.iter().collect::<Vec<_>>()[..] {
                [Expression::String(literal)] => literal,
                _ => return None,
            }
        }
        _ => return None,
    };
    string_value(literal)
}

/// the contents of a Luau string token, quotes off. None for the long-bracket and escaped forms, which no require path needs.
fn string_value(token: &full_moon::tokenizer::TokenReference) -> Option<String> {
    let text = trimmed(token);
    let unquoted = text
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .or_else(|| {
            text.strip_prefix('\'')
                .and_then(|rest| rest.strip_suffix('\''))
        })?;
    (!unquoted.contains('\\')).then(|| unquoted.to_string())
}

/// modules a type expression indexes, `Types` in `Types.Default`.
fn referenced_modules(node: &full_moon::ast::luau::TypeInfo) -> Vec<String> {
    references(node).0
}

/// type names a type expression uses bare, `Default` in `type X = Default`.
fn referenced_names(node: &full_moon::ast::luau::TypeInfo) -> Vec<String> {
    references(node).1
}

fn references(node: &full_moon::ast::luau::TypeInfo) -> (Vec<String>, Vec<String>) {
    use full_moon::ast::luau::TypeInfo;
    use full_moon::visitors::Visit;

    #[derive(Default)]
    struct RefVisitor {
        modules: Vec<String>,
        names: Vec<String>,
    }

    impl Visitor for RefVisitor {
        fn visit_type_info(&mut self, node: &TypeInfo) {
            match node {
                TypeInfo::Module { module, .. } => self.modules.push(trimmed(module)),
                TypeInfo::Basic(name) => self.names.push(trimmed(name)),
                // the `map` of `map<K, V>`, the parameters visit on their own
                TypeInfo::Generic { base, .. } => self.names.push(trimmed(base)),
                TypeInfo::GenericPack { name, .. } => self.names.push(trimmed(name)),
                _ => {}
            }
        }
    }

    let mut visitor = RefVisitor::default();
    node.visit(&mut visitor);
    (visitor.modules, visitor.names)
}

/// AST nodes print with surrounding trivia, whitespace and comments. trim so re-exports stay on one line.
fn trimmed(node: impl std::fmt::Display) -> String {
    node.to_string().trim().to_string()
}

fn reexport(name: &str, declared: &[String], used: &[String]) -> String {
    let angled = |params: &[String]| {
        if params.is_empty() {
            String::new()
        } else {
            format!("<{}>", params.join(", "))
        }
    };
    format!(
        "export type {name}{} = module.{name}{}",
        angled(declared),
        angled(used)
    )
}

/** finds a package's entry point relative to its root, extensionless since Luau
string requires reject extensions. checked in order, ember.toml (or lpm.toml)
`[target].main`, pesde.toml `[target].lib`, forest.json `root`, a Rojo
default.project.json tree `$path`, then conventional init file locations. */
pub fn entry_point(dir: &Path) -> Option<String> {
    if let Some(main) = own_manifest_string(dir, &["target", "main"]) {
        return Some(normalize_entry(&main));
    }
    if let Some(lib) = toml_string(dir, "pesde.toml", &["target", "lib"]) {
        return Some(normalize_entry(&lib));
    }
    if let Some(root) = forest_string(dir, "root") {
        return Some(normalize_entry(&root));
    }
    if let Some(path) = fs::read_to_string(dir.join(PROJECT_FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|json| project_tree_path(json.get("tree")?))
    {
        return Some(normalize_entry(&path));
    }

    for candidate in [
        "init.luau",
        "init.lua",
        "init.luwu",
        "src/init.luau",
        "src/init.lua",
        "src/init.luwu",
        "lib/init.luau",
        "lib/init.lua",
        "lib/init.luwu",
    ] {
        if dir.join(candidate).exists() {
            return Some(normalize_entry(candidate));
        }
    }
    None
}

/** the folder a Rojo tree mounts as the package. usually the root's own
`$path`, but `rojo::mirror_disk_layout` re-nests that under folders named
for the require path, so a single chain of them is followed down to the
`$path` it ends at. the entry reads the same before and after the rewrite.

only plain folders are followed. a package shipping a place-style project,
a DataModel of services say, names no single entry, and guessing one from
whatever it mounts first would be worse than falling through to the
conventional locations. */
fn project_tree_path(tree: &serde_json::Value) -> Option<String> {
    let mut node = tree;
    loop {
        if let Some(path) = node.get("$path").and_then(serde_json::Value::as_str) {
            return Some(path.to_string());
        }
        let object = node.as_object()?;
        match object.get("$className").and_then(serde_json::Value::as_str) {
            None | Some("Folder") => {}
            Some(_) => return None,
        }
        // $className and friends describe the node, anything else is a child
        let mut children: Vec<_> = object
            .iter()
            .filter(|(key, _)| !key.starts_with('$'))
            .collect();
        /* `rojo::mount_nested_packages` adds `packages` to this very file
        between two reads of this function, so discount it and the entry
        reads the same either side of the mount. not when it's all there is
        though: a tree that really does mount a folder by that name still
        names an entry, and the mount refuses such a tree anyway */
        if children.len() > 1 {
            children.retain(|(key, _)| key.as_str() != PACKAGES_DIR);
        }
        let mut children = children.into_iter();
        let (_, only) = children.next()?;
        if children.next().is_some() {
            // several children, no single folder is "the package"
            return None;
        }
        node = only;
    }
}

/** folders a guess never looks in. output roots embr or the package itself
wrote, and the places a repo keeps code that isn't the library. */
const GUESS_SKIPS: &[&str] = &[
    ".git",
    ".ember",
    // a store left by an install from before the ember rename
    ".lpm",
    PACKAGES_DIR,
    "node_modules",
    "test",
    "tests",
    "spec",
    "specs",
    "example",
    "examples",
    "docs",
];

/** last resort for a package that names no entry point anywhere, `synttx/vow`
being one: a single `src/vow.luau` with no ember.toml, pesde.toml, project file
or init file to say so.

two things are worth guessing from. a package that ships exactly one Luau
file means that file, whatever it's called. one that ships several, but one
named after the package, means that one, which is the same convention Rojo
users get from mounting a folder. anything less clear stays None: a wrong
link file is worse than none, and `[dependencies]` can state an `entry`
outright, see [`Dependency::entry`].

test and example folders are skipped, so a library with a `tests/` beside it
still reads as the one file it is. */
pub fn guess_entry(dir: &Path) -> Option<String> {
    let mut files = Vec::new();
    collect_sources(dir, dir, &mut files).ok()?;

    if let [only] = files.as_slice() {
        return Some(normalize_entry(only));
    }

    let package = package_name(dir)?;
    let short = package
        .rsplit_once('/')
        .map_or(package.as_str(), |(_, s)| s);
    let mut named = files.iter().filter(|path| {
        Path::new(path)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .is_some_and(|stem| stem.eq_ignore_ascii_case(short))
    });
    let first = named.next()?;
    // two files answering to the same name is not a guess, it's a coin flip
    named.next().is_none().then(|| normalize_entry(first))
}

/// every Luau file under `dir`, package-relative with forward slashes, skipping [`GUESS_SKIPS`].
fn collect_sources(root: &Path, dir: &Path, found: &mut Vec<String>) -> Result<(), Error> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if GUESS_SKIPS
            .iter()
            .any(|skip| name.eq_ignore_ascii_case(skip))
        {
            continue;
        }

        let path = entry.path();
        if entry.file_type()?.is_dir() {
            collect_sources(root, &path, found)?;
        } else if matches!(
            path.extension().and_then(|ext| ext.to_str()),
            Some("luau" | "lua" | "luwu")
        ) {
            let relative = path.strip_prefix(root).unwrap_or(&path);
            found.push(
                relative
                    .components()
                    .map(|part| part.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/"),
            );
        }
    }
    Ok(())
}

/** the folder of a collection in a package with no entry point. `src` and
`lib` come before the root. a package with a source folder keeps its modules
there, and its root holds manifests and tooling. None = nothing to gather. */
pub fn collection_root(dir: &Path) -> Option<String> {
    ["src", "lib", ""]
        .into_iter()
        .find(|folder| !collection_members(dir, folder).is_empty())
        .map(str::to_string)
}

/** the members of a collection at `entry`, a folder with no init file. a
member is a `.luau` or `.lua` file, or a folder with an init file, one level
deep. scripts, tests, [`GUESS_SKIPS`] and names a quoted require cannot hold
stay out. empty when `entry` is a module. */
pub fn collection_members(dir: &Path, entry: &str) -> Vec<String> {
    if entry_source(dir, entry).is_some() || !entry_stays_inside(entry) {
        return Vec::new();
    }
    let Ok(children) = fs::read_dir(dir.join(entry)) else {
        return Vec::new();
    };
    let mut members: Vec<String> = children
        .filter_map(|child| {
            let path = child.ok()?.path();
            let name = path.file_name()?.to_str()?;
            let member = if path.is_dir() {
                let skipped = GUESS_SKIPS
                    .iter()
                    .any(|skip| name.eq_ignore_ascii_case(skip));
                let has_init = ["init.luau", "init.lua"]
                    .iter()
                    .any(|init| path.join(init).is_file());
                (!skipped && has_init).then_some(name)?
            } else {
                name.strip_suffix(".luau")
                    .or_else(|| name.strip_suffix(".lua"))?
            };
            let script_or_test = [".server", ".client", ".spec", ".test"]
                .iter()
                .any(|suffix| member.ends_with(suffix));
            let quotable = !member.is_empty()
                && !member.contains(['"', '\\'])
                && !member.contains(char::is_control);
            (!script_or_test && quotable).then(|| member.to_string())
        })
        .collect();
    members.sort();
    members.dedup();
    members
}

/// what a package calls itself, from whichever manifest it shipped.
fn package_name(dir: &Path) -> Option<String> {
    [
        MANIFEST_FILE,
        LEGACY_MANIFEST_FILE,
        "pesde.toml",
        "wally.toml",
    ]
    .into_iter()
    .find_map(|file| toml_string(dir, file, &["package", "name"]))
}

/** reads an extracted package's own manifest for its environment. ember.toml
(or lpm.toml) `[target].environment` first, then pesde.toml's, then wally.toml
`[package].realm`, the last two translated. */
pub fn environment(dir: &Path) -> Option<Environment> {
    if let Some(name) = own_manifest_string(dir, &["target", "environment"]) {
        return Environment::from_embr(&name).ok();
    }
    if let Some(name) = toml_string(dir, "pesde.toml", &["target", "environment"]) {
        return Environment::from_pesde(&name).ok();
    }
    if let Some(realm) = toml_string(dir, "wally.toml", &["package", "realm"]) {
        return Environment::from_wally_realm(&realm).ok();
    }
    None
}

/** an extracted package's declared runtime dependencies, as (alias,
lowercased package name) pairs, what install's nested-link pass consumes.
the first manifest with a matching table wins, same priority order as the
other readers here. ember.toml and lpm.toml read each entry's `name` key, pesde.toml
`name` or `wally` for wally-sourced entries, wally.toml
`alias = "scope/name@req"`. wally splits runtime deps by realm, so its
[server-dependencies] count too. the resolver installs them, wally.rs
chains both tables, and a server-realm package like lyra declares ALL its
deps there. reading only [dependencies] starved those packages of nested
links and left their escape requires unrewritten. a peer counts too,
ember's [peer-dependencies] and pesde's [peer_dependencies]: install
never installs one, but it links the copy that the project has, and the
package requires it through its own packages folder, as metamethods/typed
does with typed_core. dev tables stay out. missing or unparseable
manifests read as no dependencies, same stance as `toml_string`. */
pub fn declared_dependencies(dir: &Path) -> Vec<(String, String, DependencyKind)> {
    /// how one manifest flavor names the package a dependency entry means
    type DependencyName = fn(&toml::Value) -> Option<String>;
    /// a dependency table, and whether it holds peers
    type Tables = &'static [(&'static str, bool)];

    /* how an ember.toml or lpm.toml entry names its package. a path or git
    entry without `name` names it in its own manifest: it reads as "", and
    the redirect that the resolver records gives the name */
    let own: DependencyName = |entry| match entry.get("name") {
        Some(name) => Some(name.as_str()?.to_string()),
        None => (entry.get("git").is_some() || entry.get("path").is_some()).then(String::new),
    };

    let manifests: [(&str, Tables, DependencyName); 4] = [
        (
            MANIFEST_FILE,
            &[("dependencies", false), ("peer-dependencies", true)],
            own,
        ),
        (
            LEGACY_MANIFEST_FILE,
            &[("dependencies", false), ("peer-dependencies", true)],
            own,
        ),
        (
            "pesde.toml",
            &[("dependencies", false), ("peer_dependencies", true)],
            |entry| {
                let name = entry.get("name").or_else(|| entry.get("wally"))?.as_str()?;
                // pesde serializes wally package names with a "wally#" prefix
                Some(name.strip_prefix("wally#").unwrap_or(name).to_string())
            },
        ),
        (
            "wally.toml",
            &[("dependencies", false), ("server-dependencies", false)],
            |entry| {
                let spec = entry.as_str()?;
                Some(
                    spec.split_once('@')
                        .map_or(spec, |(name, _)| name)
                        .to_string(),
                )
            },
        ),
    ];

    for (file, tables, dependency_name) in manifests {
        let Some(parsed) = fs::read_to_string(dir.join(file))
            .ok()
            .and_then(|text| text.parse::<toml::Value>().ok())
        else {
            continue;
        };
        let found: Vec<_> = tables
            .iter()
            .filter_map(|(table, peer)| {
                Some((parsed.get(*table).and_then(toml::Value::as_table)?, *peer))
            })
            .collect();
        if found.is_empty() {
            continue;
        }
        return found
            .into_iter()
            .flat_map(|(table, peer)| table.iter().map(move |entry| (entry, peer)))
            // entries this flavor can't name, like workspace specifiers, are skipped
            .filter_map(|((alias, entry), peer)| {
                let name = dependency_name(entry)?.trim().to_lowercase();
                Some((alias.clone(), name, DependencyKind::of(entry, peer)))
            })
            .collect();
    }

    /* forest.json is JSON, so it comes after the loop. a key is the full
    name, and the alias defaults to the name as declared */
    let Some(table) = forest_manifest(dir).and_then(|json| json.get("dependencies").cloned())
    else {
        return Vec::new();
    };
    table
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, entry)| {
            let alias = entry
                .get("alias")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_else(|| crate::registry::index::forest::short_name(name));
            (
                alias.to_string(),
                name.trim().to_lowercase(),
                DependencyKind::Required,
            )
        })
        .collect()
}

/// how a package's manifest declares one dependency, see [`declared_dependencies`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DependencyKind {
    /// the package needs it.
    Required,
    /// `optional = true`: install may have skipped it, and the package checks at runtime.
    Optional,
    /// a peer and its version requirement. the project provides it, install never does.
    Peer(String),
}

impl DependencyKind {
    /// the kind of `entry`, a manifest's dependency value. `peer` says the table holds peers.
    fn of(entry: &toml::Value, peer: bool) -> Self {
        if peer {
            let version = entry.get("version").and_then(toml::Value::as_str);
            DependencyKind::Peer(version.unwrap_or("*").to_string())
        } else if entry.get("optional").and_then(toml::Value::as_bool) == Some(true) {
            DependencyKind::Optional
        } else {
            DependencyKind::Required
        }
    }
}

/** the aliases of the dependencies that a feature of the package at `dir`
gates and that its `enabled` features leave off, from its shipped
ember.toml or lpm.toml. install did not install them, so the nested-link
pass gives them no link and no warning. a manifest that is not there or
does not parse gates nothing. */
pub fn features_off(dir: &Path, enabled: &[String]) -> std::collections::BTreeSet<String> {
    use crate::project::manifest::features;
    let parsed = [MANIFEST_FILE, LEGACY_MANIFEST_FILE]
        .into_iter()
        .find_map(|file| {
            fs::read_to_string(dir.join(file))
                .ok()?
                .parse::<toml::Table>()
                .ok()
        });
    let Some(parsed) = parsed else {
        return std::collections::BTreeSet::new();
    };
    let table: features::Features = parsed
        .get("features")
        .cloned()
        .and_then(|table| table.try_into().ok())
        .unwrap_or_default();
    let aliases = parsed.get("dependencies").and_then(toml::Value::as_table);
    let is_alias = |alias: &str| aliases.is_some_and(|aliases| aliases.contains_key(alias));
    let enabled = enabled.iter().cloned().collect();
    features::off(&table, &enabled, &is_alias)
}

/** the `[feature-files]` of the package at `dir`, from its shipped
ember.toml or lpm.toml. a manifest that is not there, or a table that does
not parse, gives none: install then deletes nothing and links the main
entry alone, as an older embr does. */
pub fn file_features(dir: &Path) -> crate::project::manifest::features::FileFeatures {
    OWN_MANIFESTS
        .into_iter()
        .find_map(|file| {
            fs::read_to_string(dir.join(file))
                .ok()?
                .parse::<toml::Table>()
                .ok()
        })
        .and_then(|table| table.get("feature-files")?.clone().try_into().ok())
        .unwrap_or_default()
}

/** deletes from the package at `dir` the files of each file feature that
`enabled` leaves off, and each folder that this empties. the manifests
always stay. a feature whose globs do not compile keeps its files, since a
file that stays costs less than one that goes by mistake. */
pub fn remove_off_features(dir: &Path, enabled: &[String]) -> Result<(), Error> {
    let off: Vec<_> = file_features(dir)
        .into_iter()
        .filter(|(name, _)| !enabled.contains(name))
        .filter_map(|(_, feature)| crate::registry::pack::feature_filter(&feature).ok())
        .collect();
    if off.is_empty() {
        return Ok(());
    }
    let mut files = Vec::new();
    crate::registry::pack::walk(dir, dir, &[], &mut files)?;
    for file in files {
        if crate::project::manifest::is_manifest(&file)
            || !off.iter().any(|filter| filter.matches(&file))
        {
            continue;
        }
        fs::remove_file(dir.join(&file))?;
        // a folder that the feature filled alone goes too
        for folder in file.ancestors().skip(1) {
            if folder.as_os_str().is_empty() || fs::remove_dir(dir.join(folder)).is_err() {
                break;
            }
        }
    }
    Ok(())
}

/// a package's forest.json, if it ships one that parses.
fn forest_manifest(dir: &Path) -> Option<serde_json::Value> {
    serde_json::from_str(&fs::read_to_string(dir.join("forest.json")).ok()?).ok()
}

/// string field `key` of a package's forest.json.
fn forest_string(dir: &Path, key: &str) -> Option<String> {
    Some(forest_manifest(dir)?.get(key)?.as_str()?.to_string())
}

/** where a package published to Forest looks for its dependencies: the
folder forest.json's `packagesDir` names, `Packages` when it names none,
beside the module file of `entry`. None for a package with no forest.json,
or a folder name that is not one plain segment. */
pub fn forest_dependency_dir(dir: &Path, entry: &str) -> Option<PathBuf> {
    let json = forest_manifest(dir)?;
    let folder = json
        .get("packagesDir")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("Packages");
    // Forest's own rule, which also keeps a downloaded value inside the package
    let plain = folder.starts_with(|c: char| c.is_ascii_alphabetic())
        && folder
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if !plain {
        return None;
    }
    let module = entry_source(dir, entry)?;
    Some(module.parent()?.join(folder))
}

/** where a package published to pesde looks for a dependency installed for
`environment`: `<target>_packages` at its root, the folder pesde links
dependencies into. metamethods/typed requires `./luau_packages/typed_core`
from its `lib/init.luau`. None for a package that ships no pesde.toml. */
pub fn pesde_dependency_dir(dir: &Path, environment: Environment) -> Option<PathBuf> {
    dir.join("pesde.toml")
        .is_file()
        .then(|| dir.join(format!("{}_packages", environment.as_str())))
}

/** the first line of each file the Forest wally mirror generates: a root
`init.lua` that re-exports the wally package, and one link per dependency. */
const FOREST_MIRROR_MARK: &str = "--Generated by the forest wally mirror.";

/** archives sometimes wrap everything in one top-level folder, GitHub
release tarballs do. unwrap so package files sit at the root.

Forest wraps a mirrored wally package that has dependencies once more. Its
generated files sit beside the wally package's own folder and point into
Forest's layout, not embr's. they go, and the wally package moves up to the
root, where embr reads it like a download from wally. */
pub fn flatten_single_dir(dir: &Path) -> Result<(), Error> {
    flatten_once(dir)?;
    if !is_forest_generated(&dir.join("init.lua")) {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if is_forest_generated(&path) {
            fs::remove_file(path)?;
        }
    }
    flatten_once(dir)
}

fn is_forest_generated(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "lua")
        && fs::read_to_string(path).is_ok_and(|text| text.starts_with(FOREST_MIRROR_MARK))
}

fn flatten_once(dir: &Path) -> Result<(), Error> {
    let entries: Vec<_> = fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    let [only] = entries.as_slice() else {
        return Ok(());
    };
    if !only.file_type()?.is_dir() {
        return Ok(());
    }

    /* move the wrapper aside first. a child can have the wrapper's name,
    as in Forest's knit/knit, and the move up would hit the wrapper */
    let inner = dir.join(".embr-flatten");
    fs::rename(only.path(), &inner)?;
    for entry in fs::read_dir(&inner)? {
        let entry = entry?;
        fs::rename(entry.path(), dir.join(entry.file_name()))?;
    }
    fs::remove_dir(inner)?;
    Ok(())
}

/// string at `keys` in one of the package's manifests, if the file exists, parses, and has it. missing is the normal case, so no errors here.
pub(crate) fn toml_string(dir: &Path, file: &str, keys: &[&str]) -> Option<String> {
    let mut value: toml::Value = fs::read_to_string(dir.join(file)).ok()?.parse().ok()?;
    for key in keys {
        value = match value.get(key)? {
            // `[[target]]`: the first table is the project's own
            toml::Value::Array(tables) if tables.first().is_some_and(toml::Value::is_table) => {
                tables[0].clone()
            }
            found => found.clone(),
        };
    }
    value.as_str().map(str::to_string)
}

/// normalizes an entry path for a string require. forward slashes, no leading "./", no .luau/.lua extension, a bare folder resolves its init file.
pub(crate) fn normalize_entry(path: &str) -> String {
    let path = path.replace('\\', "/");
    let path = path.trim_start_matches("./").trim_matches('/');
    let path = path
        .strip_suffix(".luau")
        .or_else(|| path.strip_suffix(".lua"))
        .or_else(|| path.strip_suffix(".luwu"))
        .unwrap_or(path);
    /* init files are the folder's module, mod.rs style, so the require has to
    point at the folder. pesde manifests like lib = "/src/init.luau" hit this. */
    let path = path.strip_suffix("/init").unwrap_or(path);
    if path == "init" { "" } else { path }.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// the (alias, name) pairs of `dir`, for the tests that do not look at the kind.
    fn names(dir: &Path) -> Vec<(String, String)> {
        declared_dependencies(dir)
            .into_iter()
            .map(|(alias, name, _)| (alias, name))
            .collect()
    }

    fn write_package(dir: &Path, file: &str, contents: &str) {
        let path = dir.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    /// exports that need no imports of their own, which most sources are.
    fn type_lines<const N: usize>(lines: [&str; N]) -> Exports {
        Exports {
            types: lines.iter().map(|line| line.to_string()).collect(),
            ..Exports::default()
        }
    }

    #[test]
    fn detects_environment_from_manifests() {
        let base = std::env::temp_dir().join("embr-test-detect-env");
        let _ = fs::remove_dir_all(&base);

        let embr = base.join("embr");
        write_package(&embr, "ember.toml", "[target]\nenvironment = \"lune\"");
        assert_eq!(environment(&embr), Some(Environment::Lune));

        // a workspace member with several targets reads as its first one
        let several = base.join("several");
        write_package(
            &several,
            "ember.toml",
            "[[target]]\nenvironment = \"zune\"\nmain = \"src/init.luau\"\n\n\
             [[target]]\nenvironment = \"zune\"\nlanguage = \"alloy\"\nmain = \"out/init.luau\"\n",
        );
        assert_eq!(environment(&several), Some(Environment::Zune));
        assert_eq!(entry_point(&several).as_deref(), Some("src"));

        let pesde = base.join("pesde");
        write_package(&pesde, "pesde.toml", "[target]\nenvironment = \"roblox\"");
        assert_eq!(environment(&pesde), Some(Environment::Roblox));

        let wally = base.join("wally");
        write_package(&wally, "wally.toml", "[package]\nrealm = \"server\"");
        assert_eq!(environment(&wally), Some(Environment::Server));

        let none = base.join("none");
        fs::create_dir_all(&none).unwrap();
        assert_eq!(environment(&none), None);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn embr_manifest_takes_priority_over_wally() {
        let base = std::env::temp_dir().join("embr-test-detect-priority");
        let _ = fs::remove_dir_all(&base);

        write_package(&base, "wally.toml", "[package]\nrealm = \"server\"");
        write_package(&base, "ember.toml", "[target]\nenvironment = \"luau\"");
        assert_eq!(environment(&base), Some(Environment::Luau));

        let _ = fs::remove_dir_all(&base);
    }

    /** chief/traits@0.2.0's manifest, verbatim. every package published
    before the ember rename ships lpm.toml, so a reader that knows only
    ember.toml finds no entry point, no environment and no dependencies,
    and the nested links that carry the package's own requires never get
    written. */
    #[test]
    fn a_pre_rename_manifest_reads_like_the_current_one() {
        let base = std::env::temp_dir().join("embr-test-legacy-manifest");
        let _ = fs::remove_dir_all(&base);

        write_package(
            &base,
            "lpm.toml",
            "[package]\nname = \"chief/traits\"\nversion = \"0.2.0\"\n\
             [target]\nenvironment = \"shared\"\nmain = \"out/lpm\"\n\
             [dependencies.core]\nname = \"chief/core\"\nversion = \"^0.2.0\"\n",
        );

        assert_eq!(environment(&base), Some(Environment::Roblox));
        assert_eq!(entry_point(&base).as_deref(), Some("out/lpm"));
        assert_eq!(package_name(&base).as_deref(), Some("chief/traits"));
        assert_eq!(
            names(&base),
            vec![("core".to_string(), "chief/core".to_string())]
        );

        // a package carrying both is read from the current name
        write_package(&base, "ember.toml", "[target]\nenvironment = \"lune\"\n");
        assert_eq!(environment(&base), Some(Environment::Lune));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn reads_declared_dependencies_per_manifest_flavor() {
        let base = std::env::temp_dir().join("embr-test-declared-deps");
        let _ = fs::remove_dir_all(&base);

        // ember.toml reads `name` keys, lowercased. entries without one, like
        // workspace specifiers, are skipped.
        let embr = base.join("embr");
        write_package(
            &embr,
            "ember.toml",
            "[dependencies]\ncore = { name = \"Chief/Core\", version = \"^0.2.0\" }\n\
             local = { workspace = \"chief/dev\", version = \"^\" }\n",
        );
        assert_eq!(
            names(&embr),
            [("core".to_string(), "chief/core".to_string())]
        );

        /* pesde.toml reads `name`, or `wally` for wally-sourced entries,
        which pesde serializes with a "wally#" prefix the install set
        doesn't carry */
        let pesde = base.join("pesde");
        write_package(
            &pesde,
            "pesde.toml",
            "[dependencies]\nhello = { name = \"pesde/hello\", version = \"^1\" }\n\
             promise = { wally = \"wally#evaera/Promise\", version = \"^4\" }\n",
        );
        let mut deps = names(&pesde);
        deps.sort();
        assert_eq!(
            deps,
            [
                ("hello".to_string(), "pesde/hello".to_string()),
                ("promise".to_string(), "evaera/promise".to_string()),
            ]
        );

        /* a pesde peer links to the project's copy: metamethods/typed
        requires `./luau_packages/typed_core`, its peer. dev still doesn't */
        let peer = base.join("pesde-peer");
        write_package(
            &peer,
            "pesde.toml",
            "[peer_dependencies.typed_core]\nname = \"metamethods/typed_core\"\nversion = \"^0.1.0\"\n\n\
             [dev_dependencies]\nrojo = { name = \"pesde/rojo\", version = \"^7\" }\n",
        );
        assert_eq!(
            declared_dependencies(&peer),
            [(
                "typed_core".to_string(),
                "metamethods/typed_core".to_string(),
                DependencyKind::Peer("^0.1.0".to_string())
            )]
        );

        /* ember.toml marks an optional dependency, and its peers have a
        table of their own */
        let kinds = base.join("embr-kinds");
        write_package(
            &kinds,
            "ember.toml",
            "[dependencies]
signal = { name = \"acme/signal\", version = \"^1\", optional = true }
             core = { name = \"acme/core\", version = \"^1\" }

             [peer-dependencies]
React = { name = \"jsdotlua/react\", version = \"^17.0.0\" }
",
        );
        let mut deps = declared_dependencies(&kinds);
        deps.sort();
        assert_eq!(
            deps,
            [
                (
                    "React".to_string(),
                    "jsdotlua/react".to_string(),
                    DependencyKind::Peer("^17.0.0".to_string())
                ),
                (
                    "core".to_string(),
                    "acme/core".to_string(),
                    DependencyKind::Required
                ),
                (
                    "signal".to_string(),
                    "acme/signal".to_string(),
                    DependencyKind::Optional
                ),
            ]
        );

        // wally.toml reads `alias = "scope/name@req"`, req stripped.
        let wally = base.join("wally");
        write_package(
            &wally,
            "wally.toml",
            "[dependencies]\nPromise = \"evaera/promise@^4.0.0\"\n\n\
             [dev-dependencies]\nTestEZ = \"roblox/testez@^0.4\"\n",
        );
        assert_eq!(
            names(&wally),
            [("Promise".to_string(), "evaera/promise".to_string())]
        );

        /* wally splits runtime deps by realm, a server package like lyra
        puts ALL its deps under [server-dependencies]. both tables count,
        dev still doesn't */
        let server = base.join("wally-server");
        write_package(
            &server,
            "wally.toml",
            "[package]\nrealm = \"server\"\n\n\
             [dependencies]\nSignal = \"a/signal@^1\"\n\n\
             [server-dependencies]\nPromise = \"evaera/promise@4.0.0\"\n\
             GreenTea = \"corecii/greentea@0.4.11\"\n\n\
             [dev-dependencies]\nJest = \"jsdotlua/jest@3.10.0\"\n",
        );
        let mut server_deps = names(&server);
        server_deps.sort();
        assert_eq!(
            server_deps,
            [
                ("GreenTea".to_string(), "corecii/greentea".to_string()),
                ("Promise".to_string(), "evaera/promise".to_string()),
                ("Signal".to_string(), "a/signal".to_string()),
            ]
        );

        // no manifests at all -> no dependencies.
        let none = base.join("none");
        fs::create_dir_all(&none).unwrap();
        assert!(names(&none).is_empty());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn declared_dependencies_follow_reader_priority() {
        let base = std::env::temp_dir().join("embr-test-declared-deps-priority");
        let _ = fs::remove_dir_all(&base);

        // an ember.toml [dependencies] table wins outright over wally.toml...
        write_package(
            &base,
            "ember.toml",
            "[dependencies]\ncore = { name = \"acme/core\", version = \"^\" }\n",
        );
        write_package(&base, "wally.toml", "[dependencies]\nOther = \"a/b@^1\"\n");
        assert_eq!(
            names(&base),
            [("core".to_string(), "acme/core".to_string())]
        );

        // ...but an ember.toml without one falls through to the next manifest.
        fs::write(
            base.join("ember.toml"),
            "[package]\nname = \"acme/thing\"\n",
        )
        .unwrap();
        assert_eq!(names(&base), [("Other".to_string(), "a/b".to_string())]);

        let _ = fs::remove_dir_all(&base);
    }

    /** sleitnick/knit 1.7.0 as Forest's mirror ships it: the wally package
    in knit/knit, a generated root init.lua, and one generated link per
    dependency. the wally package is what must be left. */
    #[test]
    fn unwraps_a_forest_mirror_of_a_wally_package() {
        let base = std::env::temp_dir().join("embr-test-forest-mirror");
        let _ = fs::remove_dir_all(&base);
        let outer = base.join("knit");
        write_package(
            &outer,
            "init.lua",
            "--Generated by the forest wally mirror. Re-exports the package's root module.\nreturn require(script[\"knit\"])\n",
        );
        write_package(
            &outer,
            "Promise.lua",
            "--Generated by the forest wally mirror. Wally-style sibling link.\nreturn require(script.Parent.Packages[\"Promise\"])\n",
        );
        write_package(
            &outer.join("knit"),
            "init.lua",
            "return require(script.KnitServer)",
        );
        write_package(
            &outer.join("knit"),
            "wally.toml",
            "[package]\nname = \"sleitnick/knit\"\nrealm = \"shared\"\n\n[dependencies]\nPromise = \"evaera/promise@^4\"\n",
        );

        flatten_single_dir(&base).unwrap();
        let mut left: Vec<_> = fs::read_dir(&base)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        left.sort();
        assert_eq!(left, ["init.lua", "wally.toml"]);
        assert_eq!(environment(&base), Some(Environment::Roblox));
        assert_eq!(
            names(&base),
            vec![("Promise".to_string(), "evaera/promise".to_string())]
        );

        // a plain init.lua is no mirror and stays
        let plain = base.join("plain");
        write_package(&plain.join("pkg"), "init.lua", "return {}");
        write_package(&plain.join("pkg"), "Other.lua", "return 1");
        flatten_single_dir(&plain).unwrap();
        assert!(plain.join("init.lua").exists() && plain.join("Other.lua").exists());

        let _ = fs::remove_dir_all(&base);
    }

    /// stratiz/DataStream and bajsucks/conch, both published to Forest.
    #[test]
    fn reads_a_forest_manifest() {
        let base = std::env::temp_dir().join("embr-test-forest-manifest");
        let _ = fs::remove_dir_all(&base);

        let stream = base.join("datastream");
        write_package(
            &stream,
            "forest.json",
            r#"{"dependencies":{"stratiz/Cleaner":"^1.0.0","stratiz/Signal":{"version":"^1.0.0"}},
               "platform":"roblox","root":"src/init.luau"}"#,
        );
        write_package(&stream.join("src"), "init.luau", "return {}");
        assert_eq!(entry_point(&stream).as_deref(), Some("src"));
        assert_eq!(
            names(&stream),
            vec![
                ("Cleaner".to_string(), "stratiz/cleaner".to_string()),
                ("Signal".to_string(), "stratiz/signal".to_string()),
            ]
        );
        assert_eq!(
            forest_dependency_dir(&stream, "src"),
            Some(stream.join("src").join("Packages"))
        );

        // a renamed folder and an alias, with a Windows path in root
        let conch = base.join("conch");
        write_package(
            &conch,
            "forest.json",
            r#"{"dependencies":{"bajsucks/conch_language":{"alias":"language","version":"^0.4.0"}},
               "packagesDir":"roblox_packages","platform":"roblox","root":"src\\init.luau"}"#,
        );
        write_package(&conch.join("src"), "init.luau", "return {}");
        assert_eq!(entry_point(&conch).as_deref(), Some("src"));
        assert_eq!(
            names(&conch),
            vec![(
                "language".to_string(),
                "bajsucks/conch_language".to_string()
            )]
        );
        assert_eq!(
            forest_dependency_dir(&conch, "src"),
            Some(conch.join("src").join("roblox_packages"))
        );

        // a folder name that climbs out of the package is refused
        write_package(&conch, "forest.json", r#"{"packagesDir":"../escape"}"#);
        assert_eq!(forest_dependency_dir(&conch, "src"), None);
        // no forest.json, no Forest folder
        assert_eq!(forest_dependency_dir(&base, ""), None);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn flattens_single_wrapper_directory() {
        let base = std::env::temp_dir().join("embr-test-flatten");
        let _ = fs::remove_dir_all(&base);
        let wrapper = base.join("pkg-1.0.0");
        fs::create_dir_all(wrapper.join("src")).unwrap();
        fs::write(wrapper.join("init.luau"), "return {}").unwrap();

        flatten_single_dir(&base).unwrap();
        assert!(base.join("init.luau").exists());
        assert!(base.join("src").exists());
        assert!(!base.join("pkg-1.0.0").exists());

        let _ = fs::remove_dir_all(&base);
    }

    /** synttx/vow's shape: one `src/vow.luau` and nothing that names it, no
    ember.toml, no pesde.toml, no project file, no init file. detection has
    nothing to go on, so the guess is all that stands between it and no link
    file at all. */
    #[test]
    fn guesses_an_entry_from_what_a_package_ships() {
        let base = std::env::temp_dir().join("embr-test-guess-entry");
        let _ = fs::remove_dir_all(&base);

        // the only Luau file it ships, whatever it happens to be called
        let vow = base.join("vow");
        write_package(&vow, "wally.toml", "[package]\nname = \"synttx/vow\"\n");
        write_package(&vow.join("src"), "vow.luau", "return {}");
        assert_eq!(entry_point(&vow), None, "nothing declares it");
        assert_eq!(guess_entry(&vow).as_deref(), Some("src/vow"));

        // several files, but one carries the package's own name
        let named = base.join("named");
        write_package(&named, "wally.toml", "[package]\nname = \"synttx/vow\"\n");
        write_package(&named.join("src"), "Vow.luau", "return {}");
        write_package(&named.join("src"), "types.luau", "return {}");
        assert_eq!(
            guess_entry(&named).as_deref(),
            Some("src/Vow"),
            "matched case-insensitively, Roblox code capitalizes"
        );

        // a test folder beside the library still leaves one file
        let tested = base.join("tested");
        write_package(&tested.join("src"), "vow.luau", "return {}");
        write_package(&tested.join("tests"), "vow.spec.luau", "return {}");
        assert_eq!(guess_entry(&tested).as_deref(), Some("src/vow"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn refuses_to_guess_when_the_answer_is_a_coin_flip() {
        let base = std::env::temp_dir().join("embr-test-guess-refuses");
        let _ = fs::remove_dir_all(&base);

        // two files, neither named for the package
        let unclear = base.join("unclear");
        write_package(&unclear, "wally.toml", "[package]\nname = \"acme/thing\"\n");
        write_package(&unclear.join("src"), "one.luau", "return {}");
        write_package(&unclear.join("src"), "two.luau", "return {}");
        assert_eq!(guess_entry(&unclear), None);

        // two that answer to the same name
        let twice = base.join("twice");
        write_package(&twice, "wally.toml", "[package]\nname = \"acme/thing\"\n");
        write_package(&twice, "thing.luau", "return {}");
        write_package(&twice.join("src"), "thing.luau", "return {}");
        assert_eq!(guess_entry(&twice), None);

        // and nothing to guess from at all
        let empty = base.join("empty");
        write_package(&empty, "README.md", "no code here");
        assert_eq!(guess_entry(&empty), None);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn detects_entry_points_in_priority_order() {
        let base = std::env::temp_dir().join("embr-test-detect-entry");
        let _ = fs::remove_dir_all(&base);

        // ember.toml main wins over everything.
        let a = base.join("a");
        write_package(&a, "ember.toml", "[target]\nmain = \"src/main.luau\"");
        write_package(&a, "init.luau", "");
        assert_eq!(entry_point(&a).as_deref(), Some("src/main"));

        // pesde.toml lib next.
        let b = base.join("b");
        write_package(&b, "pesde.toml", "[target]\nlib = \"lib.luau\"");
        assert_eq!(entry_point(&b).as_deref(), Some("lib"));

        // Rojo tree path, a folder whose init file resolves at require time.
        let c = base.join("c");
        write_package(
            &c,
            "default.project.json",
            r#"{"name": "pkg", "tree": {"$path": "src"}}"#,
        );
        assert_eq!(entry_point(&c).as_deref(), Some("src"));

        // conventional fallbacks.
        let d = base.join("d");
        write_package(&d.join("src"), "init.lua", "");
        assert_eq!(entry_point(&d).as_deref(), Some("src"));

        let e = base.join("e");
        fs::create_dir_all(&e).unwrap();
        assert_eq!(entry_point(&e), None);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn entry_point_survives_the_rojo_rewrite() {
        /* install mirrors a shipped project file onto the disk layout after
        reading the entry. later passes, nested links, read it again, so
        both shapes have to answer the same */
        let base = std::env::temp_dir().join("embr-test-entry-after-rewrite");
        let _ = fs::remove_dir_all(&base);
        let rewrite = |dir: &Path| {
            crate::project::rojo::mirror_disk_layout(dir, &mut |message| {
                panic!("unexpected warning: {message}")
            })
        };

        // a folder mount, and a file mount that resolves to the same entry
        for path in ["lib", "lib/init.luau"] {
            let package = base.join(path.replace('/', "_"));
            write_package(
                &package,
                PROJECT_FILE,
                &format!(r#"{{"name": "promise", "tree": {{"$path": "{path}"}}}}"#),
            );
            write_package(&package.join("lib"), "init.luau", "return {}");

            assert_eq!(entry_point(&package).as_deref(), Some("lib"), "for {path}");
            rewrite(&package);
            assert_eq!(
                entry_point(&package).as_deref(),
                Some("lib"),
                "after rewriting {path}"
            );
        }

        /* a place-style project names no single entry, so it keeps falling
        through to the conventional locations rather than mounting whatever
        it happens to reach first */
        let place = base.join("place");
        write_package(
            &place,
            PROJECT_FILE,
            r#"{"name": "x", "tree": {"$className": "DataModel",
                "ReplicatedStorage": {"Packages": {"$path": "Packages"}}}}"#,
        );
        assert_eq!(entry_point(&place), None);
        write_package(&place.join("src"), "init.luau", "return {}");
        assert_eq!(entry_point(&place).as_deref(), Some("src"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn entry_point_survives_the_packages_mount() {
        /* the nested-link pass mounts `packages` into that same file, and a
        dependent reads this entry back afterwards to link against it. a
        package that is both dependency and dependent is read on both sides
        of its own mount, so the answer has to hold across it */
        let base = std::env::temp_dir().join("embr-test-entry-after-mount");
        let _ = fs::remove_dir_all(&base);

        /* `out` is roblox-ts shaped and `Maid.lua` a single file package:
        entries the conventional fallbacks can't recover */
        for (path, entry) in [("lib", "lib"), ("out", "out"), ("Maid.lua", "Maid")] {
            let package = base.join(path.replace(['/', '.'], "_"));
            write_package(
                &package,
                PROJECT_FILE,
                &format!(r#"{{"name": "pkg", "tree": {{"$path": "{path}"}}}}"#),
            );
            write_package(
                &package.join("packages/roblox"),
                "Promise.luau",
                "return nil",
            );
            let panicking = &mut |message| panic!("unexpected warning: {message}");

            crate::project::rojo::mirror_disk_layout(&package, panicking);
            assert_eq!(entry_point(&package).as_deref(), Some(entry), "for {path}");
            crate::project::rojo::mount_nested_packages(&package, panicking);

            // the mount really happened, so the invariant below is tested
            let project: serde_json::Value =
                serde_json::from_str(&fs::read_to_string(package.join(PROJECT_FILE)).unwrap())
                    .unwrap();
            assert_eq!(
                project["tree"]["packages"]["$path"], "packages",
                "for {path}"
            );
            assert_eq!(
                entry_point(&package).as_deref(),
                Some(entry),
                "after mounting packages into {path}"
            );
        }

        /* a package whose source folder really is called `packages`. the
        mount refuses that tree rather than clobber the child, so the entry
        has to keep reading through it instead of discounting it as ours */
        let own = base.join("own_packages");
        write_package(
            &own,
            PROJECT_FILE,
            r#"{"name": "pkg", "tree": {"$path": "packages"}}"#,
        );
        write_package(&own.join("packages"), "init.luau", "return {}");
        let panicking = &mut |message| panic!("unexpected warning: {message}");

        crate::project::rojo::mirror_disk_layout(&own, panicking);
        assert_eq!(entry_point(&own).as_deref(), Some("packages"));
        crate::project::rojo::mount_nested_packages(&own, panicking);
        assert_eq!(
            entry_point(&own).as_deref(),
            Some("packages"),
            "a tree that mounts a folder of its own by that name"
        );

        let _ = fs::remove_dir_all(&base);
    }

    /// #43: a project that asks for instance requires gets dot chains in its links.
    #[test]
    fn link_files_take_the_require_style() {
        assert_eq!(
            link_contents_at(
                "../.ember/evaera_promise",
                "lib",
                &type_lines(["export type Status = module.Status"]),
                RequireStyle::Instance,
            ),
            "local module = require(script.Parent.Parent[\".ember\"].evaera_promise.lib)\n\
             export type Status = module.Status\n\
             return module\n"
        );
    }

    #[test]
    fn link_files_require_the_stored_package() {
        assert_eq!(
            link_contents("evaera_promise", "lib", &Exports::default()),
            "return require(\"./.ember/evaera_promise/lib\")\n"
        );
        assert_eq!(
            link_contents(
                "evaera_promise",
                "lib",
                &type_lines(["export type Status = module.Status"])
            ),
            "local module = require(\"./.ember/evaera_promise/lib\")\n\
             export type Status = module.Status\n\
             return module\n"
        );
        assert_eq!(normalize_entry("./src\\init.luau"), "src".to_string());
        assert_eq!(normalize_entry("lib.lua"), "lib".to_string());
        assert_eq!(normalize_entry("src"), "src".to_string());
    }

    /** a collection gathers the modules one level deep. scripts, tests,
    folders with no init and the folders a guess skips stay out. */
    #[test]
    fn an_entry_outside_the_package_is_no_entry() {
        for inside in ["", "src", "src/lib", "lib.v2/init"] {
            assert!(entry_stays_inside(inside), "{inside}");
        }
        for outside in [
            "..",
            "../x",
            "src/../../x",
            "../../../../../outside/x",
            "/etc/passwd",
            "C:/Windows/x",
            "C:x",
            "..\\..\\x",
            "\\\\server\\share\\x",
            "./x",
        ] {
            assert!(!entry_stays_inside(outside), "{outside}");
        }

        let base = std::env::temp_dir().join("embr-test-entry-outside");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("pkg")).unwrap();
        fs::write(base.join("x.luau"), "return 1\n").unwrap();
        fs::write(base.join("init.luau"), "return 1\n").unwrap();
        assert_eq!(entry_source(&base.join("pkg"), "../x"), None);
        assert!(collection_members(&base.join("pkg"), "..").is_empty());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn collections_gather_the_modules_one_level_deep() {
        let base = std::env::temp_dir().join("embr-test-collection-members");
        let _ = fs::remove_dir_all(&base);
        for file in [
            "src/Signal.luau",
            "src/Promise.lua",
            "src/Spring/init.luau",
            "src/Spring/solver.luau",
            "src/my-module.luau",
            "src/end.luau",
            "src/Loose/inner.luau",
            "src/tests/init.luau",
            "src/Run.server.luau",
            "src/Ui.client.luau",
            "src/Signal.spec.luau",
            "src/Promise.test.luau",
            "src/notes.md",
            "build.luau",
        ] {
            write_package(&base, file, "return {}\n");
        }
        assert_eq!(
            collection_members(&base, "src"),
            ["Promise", "Signal", "Spring", "end", "my-module"]
        );
        // a folder with an init file is a module, not a collection
        assert!(collection_members(&base, "src/Spring").is_empty());
        // `src` wins over the root, which holds tooling
        assert_eq!(collection_root(&base).as_deref(), Some("src"));

        let flat = base.join("flat");
        write_package(&flat, "A.luau", "return {}\n");
        write_package(&flat, "wally.toml", "[package]\nname = \"acme/flat\"\n");
        assert_eq!(collection_root(&flat).as_deref(), Some(""));

        let empty = base.join("empty");
        write_package(&empty, "README.md", "");
        assert_eq!(collection_root(&empty), None);

        // a name that would break out of the quoted require stays out
        #[cfg(unix)]
        {
            let odd = base.join("odd");
            write_package(&odd, "fine.luau", "return {}\n");
            write_package(&odd, "a\"b.luau", "return {}\n");
            write_package(&odd, "a\\b.luau", "return {}\n");
            assert_eq!(collection_members(&odd, ""), ["fine"]);
        }

        let _ = fs::remove_dir_all(&base);
    }

    /** a Roblox collection requires a member on its first read, so a client
    never runs a server module. elsewhere the members load at once. */
    #[test]
    fn collection_links_load_each_member_on_its_first_read() {
        let collection = |lazy: bool| Exports {
            members: ["Signal", "end", "my-module"].map(str::to_string).to_vec(),
            lazy,
            ..Exports::default()
        };

        let lazy = link_contents("scope_utils", "src", &collection(true));
        assert!(
            lazy.starts_with(
                "local loaders: { [string]: () -> any } = {\n\
                 \tSignal = function()\n\
                 \t\treturn require(\"./.ember/scope_utils/src/Signal\")\n\
                 \tend,\n\
                 \t[\"end\"] = function()\n\
                 \t\treturn require(\"./.ember/scope_utils/src/end\")\n\
                 \tend,\n\
                 \t[\"my-module\"] = function()\n\
                 \t\treturn require(\"./.ember/scope_utils/src/my-module\")\n\
                 \tend,\n\
                 }\n\
                 \n\
                 export type Modules = {\n\
                 \tSignal: typeof(require(\"./.ember/scope_utils/src/Signal\")),\n\
                 \t[\"end\"]: typeof(require(\"./.ember/scope_utils/src/end\")),\n\
                 \t[\"my-module\"]: typeof(require(\"./.ember/scope_utils/src/my-module\")),\n\
                 }\n"
            ),
            "{lazy}"
        );
        assert!(lazy.contains("__index = function(modules: any, name: string)"));
        assert!(lazy.ends_with("}) :: any) :: Modules\n"), "{lazy}");

        let instance = link_contents_at(
            "../.ember/scope_utils",
            "",
            &collection(true),
            RequireStyle::Instance,
        );
        assert!(
            instance.contains(
                "\t[\"my-module\"]: typeof(require(script.Parent.Parent[\".ember\"].scope_utils[\"my-module\"])),\n"
            ),
            "{instance}"
        );

        assert_eq!(
            link_contents("scope_utils", "src", &collection(false)),
            "local modules = {\n\
             \tSignal = require(\"./.ember/scope_utils/src/Signal\"),\n\
             \t[\"end\"] = require(\"./.ember/scope_utils/src/end\"),\n\
             \t[\"my-module\"] = require(\"./.ember/scope_utils/src/my-module\"),\n\
             }\n\
             \n\
             export type Modules = typeof(modules)\n\
             \n\
             return modules\n"
        );
    }

    #[test]
    fn absurdly_nested_sources_are_refused_not_crashed() {
        /* full_moon recurses per nesting level. past the guard's ceiling the source
        is refused before the parser can eat the stack. this once aborted the whole
        install with a stack overflow. */
        let depth = 2000;
        let deep = format!(
            "export type Deep = {}number{}\nreturn {{}}\n",
            "{ a: ".repeat(depth),
            " }".repeat(depth)
        );
        assert_eq!(exported_types(&deep, &RequireFrame::init("")), None);

        // deep-but-sane nesting still parses on the roomy parser thread.
        let sane = format!(
            "export type Deep = {}number{}\nreturn {{}}\n",
            "{ a: ".repeat(100),
            " }".repeat(100)
        );
        assert_eq!(
            exported_types(&sane, &RequireFrame::init(""))
                .unwrap()
                .types,
            ["export type Deep = module.Deep"]
        );

        assert_eq!(bracket_depth("({[]})"), 3);
        assert_eq!(bracket_depth("}}}((("), 3);
        assert_eq!(bracket_depth("plain"), 0);
    }

    /// the deepest source the guard lets through. it refuses `>` the ceiling, so this is it.
    #[cfg(not(debug_assertions))]
    fn worst_case_source() -> String {
        format!(
            "export type Deep = {}number{}\nreturn {{}}\n",
            "{ a: ".repeat(MAX_NESTING_DEPTH),
            " }".repeat(MAX_NESTING_DEPTH)
        )
    }

    /** how much of the parse thread's 64 MiB the worst case actually needs.

    measured by bisection on this fixture, and the two profiles are nothing
    alike.

      release (lto = "fat", opt-level = "s")   aborts at 8 MiB, passes at 10
      release (lto = "thin", opt-level = 3)    aborts at 8 MiB, passes at 10
      dev (unoptimized)                        aborts at 32 MiB, passes at 48

    so the profile change did not move the per-frame cost, and the shipped
    binary has roughly 6x headroom, not the ~135 KiB-per-level a naive
    PARSE_STACK_BYTES / MAX_NESTING_DEPTH division suggests. An unoptimized
    build wants closer to five times that, leaving only ~1.3x, which is why
    both of the max-depth tests are release-only. run under `cargo test`
    they sit near enough to the edge that a slightly different toolchain
    tips them over, and stack exhaustion does not fail politely.

    that is also the whole reason this one runs on a deliberately SMALL stack
    rather than the production 64 MiB. At 64 a regression would have to
    quadruple per-frame cost before anything noticed, and the first sign would
    be a user's install aborting. at 16 the same regression trips here first,
    with ~1.6x of slack so ordinary codegen churn is not noise.

    when it does trip, the symptom is the whole test binary dying with
    STATUS_STACK_OVERFLOW and no per-test attribution, because that is what
    stack exhaustion does, see MAX_NESTING_DEPTH. re-run the bisection above
    before touching either constant. */
    #[cfg(not(debug_assertions))]
    #[test]
    fn parser_stack_stays_within_a_sixth_of_its_budget() {
        let deep = worst_case_source();
        let outcome = std::thread::Builder::new()
            .stack_size(16 * 1024 * 1024)
            .spawn(move || extract_types(&deep, &RequireFrame::init("")))
            .expect("probe thread")
            .join();
        assert_eq!(
            outcome.expect("parser overflowed a 16 MiB stack"),
            Some(type_lines(["export type Deep = module.Deep"]))
        );
    }

    /** the guard's own ceiling, parsed for real.

    `absurdly_nested_sources_are_refused_not_crashed` covers depth 2000, refused
    before the parser runs, and depth 100, which parses comfortably. that leaves
    the case that actually costs the most stack untested, one notch under
    MAX_NESTING_DEPTH, so it clears the guard and then recurses all the way down.

    that gap is worth closing because the margin is a budget with a compiler on
    the other side of it, PARSE_STACK_BYTES against however many bytes per
    recursion level full_moon compiles down to, and inlining decisions move the
    second number. lto, opt-level, and a toolchain bump all change inlining, and
    the failure mode is a stack overflow, which aborts the process and cannot be
    caught, see MAX_NESTING_DEPTH's comment. run this under `--release` as well
    as dev. a dev-profile pass proves nothing about a release inlining change. */
    /* release-only for the same reason as the canary above. an unoptimized
    build needs ~48 MiB of the 64 to parse this, and a margin that thin turns
    an unrelated toolchain bump into an aborted test binary. the guard logic
    itself stays covered in every profile by
    `absurdly_nested_sources_are_refused_not_crashed`, which works at depths
    where dev has room to spare, 2000 refused, 100 parsed. */
    #[cfg(not(debug_assertions))]
    #[test]
    fn nesting_at_the_ceiling_still_parses() {
        let deep = worst_case_source();
        /* pinned, not bounded. `<= MAX_NESTING_DEPTH` would also hold for a
        fixture nested five levels deep, and the whole point is to sit exactly
        where the guard stops refusing. it refuses `>`, so the ceiling itself
        gets through and is the most expensive input embr will ever parse */
        assert_eq!(bracket_depth(&deep), MAX_NESTING_DEPTH);
        assert_eq!(
            exported_types(&deep, &RequireFrame::init(""))
                .unwrap()
                .types,
            ["export type Deep = module.Deep"]
        );
    }

    #[test]
    fn extracts_exported_types_for_reexport() {
        let source = r#"
            local private = {}
            type Hidden = { secret: boolean } -- not exported: stays hidden
            export type Status = "Started" | "Resolved"
            export type Promise<T> = { andThen: (Promise<T>, (T) -> ()) -> Promise<T> }
            export type Result<T, E = string> = { ok: T?, err: E? }
            export type Pack<T...> = (T...) -> ()
            return private
        "#;

        assert_eq!(
            exported_types(source, &RequireFrame::init(""))
                .unwrap()
                .types,
            [
                "export type Status = module.Status",
                "export type Promise<T> = module.Promise<T>",
                // declaration keeps the default, use side drops it.
                "export type Result<T, E = string> = module.Result<T, E>",
                "export type Pack<T...> = module.Pack<T...>",
            ]
        );

        assert_eq!(
            exported_types("return {}", &RequireFrame::init("")).unwrap(),
            Exports::default()
        );
        // non-Luau input parses to nothing, not bad re-exports.
        assert_eq!(exported_types("local = = =", &RequireFrame::init("")), None);
    }

    /** the shape issue #39 reported: a package whose types live in a second
    module, reached through a require the entry point makes.

    two things have to happen for `Signal` to mean anything in a consumer.
    the module the default comes from has to be required here too, and the
    default itself has to be hoisted into an alias, because Luau rejects a
    dotted type in default position however the module is bound. */
    #[test]
    fn defaults_reaching_into_another_module_bring_it_along() {
        let source = r#"
            local Types = require("@self/Types")
            export type Signal<Signature = Types.DefaultSignature> = Types.Signal<Signature>
            export type Wrap<Other> = Types.Wrap<Other>
            return {}
        "#;

        // the entry is src/init.luau, so `@self/` is its own folder
        let exports = exported_types(source, &RequireFrame::init("src")).unwrap();
        assert_eq!(
            exports.imports,
            [("Types".to_string(), "src/Types".to_string())]
        );
        assert_eq!(
            exports.aliases,
            ["type __ember_Signal_Signature = Types.DefaultSignature"]
        );
        assert_eq!(
            exports.types,
            [
                "export type Signal<Signature = __ember_Signal_Signature> = module.Signal<Signature>",
                // no default, nothing to hoist, and no second import either
                "export type Wrap<Other> = module.Wrap<Other>",
            ]
        );

        assert_eq!(
            link_contents("nowoshire_namedsignal", "src", &exports),
            "local module = require(\"./.ember/nowoshire_namedsignal/src\")\n\
             local Types = require(\"./.ember/nowoshire_namedsignal/src/Types\")\n\
             type __ember_Signal_Signature = Types.DefaultSignature\n\
             export type Signal<Signature = __ember_Signal_Signature> = module.Signal<Signature>\n\
             export type Wrap<Other> = module.Wrap<Other>\n\
             return module\n"
        );
    }

    /** a default the link file can't point at costs its default, not the type.
    `Signal<T>` still checks; only the bare `Signal` stops resolving, which
    beats a link file naming something that isn't there. */
    #[test]
    fn unreachable_defaults_leave_the_parameter_alone() {
        let cases = [
            // a type the source keeps to itself
            (
                r#"
                type Private = () -> ()
                export type Signal<S = Private> = { fire: S }
                return {}
                "#,
                "export type Signal<S> = module.Signal<S>",
            ),
            // a module embr can't resolve to a path of its own
            (
                r#"
                local Task = require("@lune/task")
                export type Handle<S = Task.Handle> = S
                return {}
                "#,
                "export type Handle<S> = module.Handle<S>",
            ),
            // an alias would have to hold `T`, which only exists inside the declaration
            (
                r#"
                local Types = require("@self/Types")
                export type Of<T, U = Types.Wrap<T>> = { value: U }
                return {}
                "#,
                "export type Of<T, U> = module.Of<T, U>",
            ),
            // the defaults must come last, so `T` loses a default that it could keep
            (
                r#"
                type Private = number
                export type Pair<T = string, U = Private> = { T | U }
                return {}
                "#,
                "export type Pair<T, U> = module.Pair<T, U>",
            ),
        ];

        for (source, expected) in cases {
            let exports = exported_types(source, &RequireFrame::init("src")).unwrap();
            assert_eq!(exports.types, [expected]);
            // a dropped default drags in nothing
            assert!(exports.imports.is_empty(), "{source}");
            assert!(exports.aliases.is_empty(), "{source}");
        }
    }

    /** which folder a require resolves against, the rule
    `requires::parse_chain` writes chains with, read backwards. */
    #[test]
    fn require_frames_follow_the_init_file_rule() {
        let init = RequireFrame::init("src");
        // an init file IS its folder: its children need @self, its siblings sit above it
        assert_eq!(
            resolve_import("@self/Types", &init).as_deref(),
            Some("src/Types")
        );
        assert_eq!(resolve_import("./Types", &init).as_deref(), Some("Types"));
        assert_eq!(resolve_import("../Types", &init), None); // out of the package

        // a plain file has both frames where it sits
        let file = RequireFrame::file("src");
        assert_eq!(
            resolve_import("./Types", &file).as_deref(),
            Some("src/Types")
        );
        assert_eq!(
            resolve_import("@self/Types", &file).as_deref(),
            Some("src/Types")
        );
        assert_eq!(resolve_import("../Types", &file).as_deref(), Some("Types"));

        // a root init has no siblings inside the package at all
        assert_eq!(resolve_import("./Types", &RequireFrame::init("")), None);
        assert_eq!(
            resolve_import("@self/lib/Types", &RequireFrame::init("")).as_deref(),
            Some("lib/Types")
        );

        // nothing else is a path this side can follow
        assert_eq!(resolve_import("@lune/task", &init), None);
        assert_eq!(resolve_import("Types", &init), None);
        assert_eq!(resolve_import("@self/../../escape", &init), None);
    }

    /// which frames a package's entry actually gets, read off the file it resolves to.
    #[test]
    fn frames_come_from_the_resolved_entry_file() {
        let base = std::env::temp_dir().join("embr-test-require-frames");
        let _ = fs::remove_dir_all(&base);

        let init = base.join("init-style");
        write_package(&init.join("src"), "init.luau", "return {}");
        assert_eq!(RequireFrame::of(&init, "src"), RequireFrame::init("src"));

        let flat = base.join("file-style");
        write_package(&flat.join("src"), "lib.luau", "return {}");
        assert_eq!(
            RequireFrame::of(&flat, "src/lib"),
            RequireFrame::file("src")
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn reexports_exported_type_functions_with_parameters() {
        let source = r#"
            export type function Partial(ty)
                return ty
            end
            export type function Constant()
                return types.singleton("x")
            end
            return {}
        "#;

        // parameterless type functions can't be restated as a declaration.
        assert_eq!(
            exported_types(source, &RequireFrame::init(""))
                .unwrap()
                .types,
            ["export type Partial<ty> = module.Partial<ty>"]
        );
    }

    #[test]
    fn entry_source_resolves_like_a_string_require() {
        let base = std::env::temp_dir().join("embr-test-entry-source");
        let _ = fs::remove_dir_all(&base);

        write_package(&base, "lib.luau", "return {}");
        assert_eq!(entry_source(&base, "lib"), Some(base.join("lib.luau")));

        write_package(&base.join("src"), "init.lua", "return {}");
        assert_eq!(entry_source(&base, "src"), Some(base.join("src/init.lua")));
        assert_eq!(entry_source(&base, "missing"), None);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn luwu_entries_resolve() {
        let base = std::env::temp_dir().join("embr-test-luwu-entry");
        let _ = fs::remove_dir_all(&base);
        write_package(&base.join("src"), "init.luwu", "export type T = number\n");

        assert_eq!(entry_source(&base, "src"), Some(base.join("src/init.luwu")));
        assert_eq!(guess_entry(&base).as_deref(), Some("src"));
        assert_eq!(normalize_entry("lib/vec.luwu"), "lib/vec");

        let _ = fs::remove_dir_all(&base);
    }

    /// the link file of a Luwu package, written the way install writes it.
    fn luwu_link(base: &Path) -> String {
        let source = entry_luau_source(base, "").expect("the entry reads");
        let exports =
            exported_types(&source, &RequireFrame::of(base, "")).expect("the stand-in parses");
        link_contents("deviaze_chimera", "", &exports)
    }

    /** chimera's shapes: traits and classes that `export .{ }` takes from
    another module, `export type .{ }` from a binding, generic classes, and
    syntax that full_moon can't read all around them. */
    #[test]
    fn luwu_entries_link_with_their_types() {
        let base = std::env::temp_dir().join("embr-test-luwu-link");
        let _ = fs::remove_dir_all(&base);
        write_package(
            &base,
            "init.luwu",
            r#"--!strict
--[=[
    shows `export type Fake = string` in a doc block

    ```luwu
    const chimera = require("@libraries/chimera")
    ```
]=]
export .{
    Component,
    Container as Box,
    helper,
    Table,
    helpers.{ count },
} = require("@self/src/core/markup")

export core = require("@self/src/core/markup")

const core_types = require("@self/src/core/markup")
export type .{
    Content,
} = core_types
export type .{ Wrapped } = core

export class Writer<T = string>(pretty = false, indent = "  ")
    function write(self, text: T): string
        return `{text} export type InInterpolation = {if self.pretty then "\n" else "}"}`
    end
end

export trait Named
    expect function name(self): string
end

class Hidden
end

export type Pair<K, V = Hidden> = { key: K, value: V }
export type Doubled = typeof({ for _, n in { 1, 2 } give n * 2 })
export type function Wrap(ty: type)
    return ty
end
-- export type InAComment = string
const text = "export type InAString = string"
const long = [==[ export type InALongString = string ]==]
"#,
        );
        write_package(
            &base.join("src/core"),
            "markup.luwu",
            r#"export trait Component
    expect function render(self): string
end

export trait Container
end

export const function helper() end

export const helpers = { count = 1 }

export trait Child
end

export class Table<Headings = "">()
end

export type Content = string | number | Child | { read string | number | Child | none }
export type Wrapped<T = number, U = Child> = { T | U }
"#,
        );

        assert_eq!(
            luwu_link(&base),
            "local module = require(\"./.ember/deviaze_chimera\")\n\
             export type Component = module.Component\n\
             export type Box = module.Box\n\
             export type Table<Headings = \"\"> = module.Table<Headings>\n\
             export type Content = module.Content\n\
             export type Wrapped<T, U> = module.Wrapped<T, U>\n\
             export type Writer<T = string> = module.Writer<T>\n\
             export type Named = module.Named\n\
             export type Pair<K, V> = module.Pair<K, V>\n\
             export type Doubled = module.Doubled\n\
             export type Wrap<ty> = module.Wrap<ty>\n\
             return module\n"
        );

        let _ = fs::remove_dir_all(&base);
    }

    /// the barrel finds the Alloy module that `alloy build` built the entry from, through `[build]`.
    #[test]
    fn alloy_links_map_the_entry_back_to_its_source() {
        let base = std::env::temp_dir().join("embr-test-alloy-barrel");
        let _ = fs::remove_dir_all(&base);
        write_package(
            &base,
            "alloy.toml",
            "[build]\nin = \"./lib/\"\nout = \"out\"\n",
        );
        write_package(
            &base.join("lib/shapes"),
            "init.aly",
            "export enum Shape as Empty end\n",
        );
        write_package(
            &base.join("out/shapes"),
            "init.luau",
            "return { Shape = Shape }\n",
        );
        write_package(&base.join("out"), "plain.luau", "return { x = 1 }\n");
        let types = type_lines(["export type Shape = module.Shape"]);
        let link = |entry: &str| alloy_link_contents(&base, "./.ember/a_b", entry, &types);

        assert_eq!(
            link("out/shapes").as_deref(),
            Some("export { Shape } from \"./.ember/a_b/lib/shapes\"\n")
        );
        // no `.aly` built `out/plain`, so Alloy reads it as Luau, the way it reads any Luau module
        assert_eq!(link("out/plain"), None);
        // outside `out`, the build wrote nothing there
        assert_eq!(link("outer/shapes"), None);

        /* an enabled file feature adds a line for its own entry, without
        a name that an earlier line passes on already */
        write_package(
            &base.join("lib/traits"),
            "init.aly",
            "export struct Trait end\n",
        );
        write_package(
            &base.join("out/traits"),
            "init.luau",
            "return { Trait = Trait, Shape = 1 }\n",
        );
        // an entry that exports nothing gets no line, not an empty `export { }`
        write_package(
            &base.join("lib/hooks"),
            "init.aly",
            "print(\"plugged in\")\n",
        );
        write_package(
            &base.join("out/hooks"),
            "init.luau",
            "print(\"plugged in\") return nil\n",
        );
        let mut joined = types.clone();
        joined.features = vec![
            FeaturePart {
                name: "hooks".to_string(),
                binding: "feature_hooks".to_string(),
                entry: "out/hooks".to_string(),
                exports: Exports::default(),
                returns_value: false,
            },
            FeaturePart {
                name: "traits".to_string(),
                binding: "feature_traits".to_string(),
                entry: "out/traits".to_string(),
                exports: type_lines(["export type Trait = feature_traits.Trait"]),
                returns_value: true,
            },
        ];
        assert_eq!(
            alloy_link_contents(&base, "./.ember/a_b", "out/shapes", &joined).as_deref(),
            Some(
                "export { Shape } from \"./.ember/a_b/lib/shapes\"\n\
                 export { Trait } from \"./.ember/a_b/lib/traits\"\n"
            )
        );

        let _ = fs::remove_dir_all(&base);
    }

    /// a default that full_moon can't read costs the defaults, not the types.
    #[test]
    fn unreadable_luwu_defaults_keep_the_types() {
        let base = std::env::temp_dir().join("embr-test-luwu-defaults");
        let _ = fs::remove_dir_all(&base);
        write_package(
            &base,
            "init.luwu",
            "export type Odd<T = 1> = { T }\nexport type Plain<T = string> = T\n",
        );

        assert_eq!(
            luwu_link(&base),
            "local module = require(\"./.ember/deviaze_chimera\")\n\
             export type Odd<T> = module.Odd<T>\n\
             export type Plain<T> = module.Plain<T>\n\
             return module\n"
        );

        let _ = fs::remove_dir_all(&base);
    }

    /// a package with three file features, the shape alloy/forge takes.
    fn forge(name: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!("embr-test-file-features-{name}"));
        let _ = fs::remove_dir_all(&base);
        write_package(
            &base,
            "ember.toml",
            "[package]\nname = \"acme/forge\"\nversion = \"1.0.0\"\n\n\
             [target]\nenvironment = \"roblox\"\nmain = \"src/init.luau\"\n\n\
             [features]\ntraits = [\"bin\"]\nbin = []\nlifecycles = []\n\n\
             [feature-files.traits]\nentry = \"src/traits\"\nfiles = [\"src/traits\"]\n\n\
             [feature-files.bin]\nentry = \"src/bin.luau\"\nfiles = [\"src/bin.luau\", \"./src/bin\"]\n\n\
             [feature-files.lifecycles]\nentry = \"src/lifecycles\"\nfiles = [\"src/lifecycles/**\"]\n",
        );
        write_package(
            &base,
            "src/init.luau",
            "export type World = { id: number }\nreturn { world = 1 }\n",
        );
        write_package(
            &base,
            "src/traits/init.luau",
            "local Types = require(\"@self/Types\")\n\
             export type Trait<T = Types.Default> = { value: T }\n\
             export type World = string\n\
             return { trait = true }\n",
        );
        write_package(
            &base,
            "src/traits/Types.luau",
            "export type Default = number\nreturn nil\n",
        );
        write_package(&base, "src/bin.luau", "return { bin = true }\n");
        write_package(&base, "src/bin/helper.luau", "return nil\n");
        write_package(
            &base,
            "src/lifecycles/init.luau",
            "return { start = true }\n",
        );
        write_package(&base, "src/lifecycles/deep/step.luau", "return nil\n");
        base
    }

    /** install deletes the files of each feature that is off, and the
    folders that this empties, and keeps everything else. */
    #[test]
    fn the_files_of_a_feature_that_is_off_go() {
        let base = forge("filter");
        remove_off_features(&base, &["traits".to_string(), "bin".to_string()]).unwrap();
        assert!(!base.join("src/lifecycles").exists());
        for kept in [
            "ember.toml",
            "src/init.luau",
            "src/traits/init.luau",
            "src/traits/Types.luau",
            "src/bin.luau",
            "src/bin/helper.luau",
        ] {
            assert!(base.join(kept).is_file(), "{kept}");
        }
        remove_off_features(&base, &[]).unwrap();
        assert!(!base.join("src/traits").exists());
        assert!(!base.join("src/bin.luau").exists());
        assert!(base.join("src/init.luau").is_file());
        // a package without the table loses nothing
        let plain = forge("filter-plain");
        fs::write(
            plain.join("ember.toml"),
            "[package]\nname = \"acme/plain\"\n",
        )
        .unwrap();
        remove_off_features(&plain, &[]).unwrap();
        assert!(plain.join("src/lifecycles/init.luau").is_file());
        let _ = fs::remove_dir_all(&base);
        let _ = fs::remove_dir_all(&plain);
    }

    /** each enabled feature is one part with its own binding. a type that
    the main module exports already stays out with a warning, and the
    imports of a part get its binding as a prefix. */
    #[test]
    fn enabled_features_become_link_parts() {
        let base = forge("parts");
        let main = type_lines(["export type World = module.World"]);
        let mut warnings = Vec::new();
        let enabled = ["traits".to_string(), "bin".to_string()];
        let parts = feature_parts(&base, &enabled, &main, "acme/forge", &mut |w| {
            warnings.push(w)
        });
        assert_eq!(
            warnings,
            [
                "warning: feature traits of acme/forge exports the type World, which an earlier part exports too; the link file keeps the first"
            ]
        );
        let names: Vec<_> = parts
            .iter()
            .map(|part| {
                (
                    part.name.as_str(),
                    part.binding.as_str(),
                    part.entry.as_str(),
                )
            })
            .collect();
        assert_eq!(
            names,
            [
                ("bin", "feature_bin", "src/bin"),
                ("traits", "feature_traits", "src/traits")
            ]
        );
        assert_eq!(
            parts[1].exports,
            Exports {
                types: vec![
                    "export type Trait<T = __ember_Trait_T> = feature_traits.Trait<T>".to_string()
                ],
                imports: vec![(
                    "feature_traits_Types".to_string(),
                    "src/traits/Types".to_string()
                )],
                aliases: vec!["type __ember_Trait_T = feature_traits_Types.Default".to_string()],
                ..Exports::default()
            }
        );
        assert!(feature_parts(&base, &[], &main, "acme/forge", &mut |_| {}).is_empty());
        let _ = fs::remove_dir_all(&base);
    }

    /** with file features on, the link file requires each entry, restates
    each part's types and merges the values into one table. with none on,
    it is the link file of today. */
    #[test]
    fn a_link_with_file_features_merges_the_parts() {
        let base = forge("link");
        let mut main = type_lines(["export type World = module.World"]);
        let enabled = ["traits".to_string(), "bin".to_string()];
        main.features = feature_parts(&base, &enabled, &main, "acme/forge", &mut |_| {});
        assert_eq!(
            link_contents_at("./.ember/acme_forge", "src", &main, RequireStyle::String),
            "local module = require(\"./.ember/acme_forge/src\")
local feature_bin = require(\"./.ember/acme_forge/src/bin\")
local feature_traits = require(\"./.ember/acme_forge/src/traits\")
export type World = module.World
local feature_traits_Types = require(\"./.ember/acme_forge/src/traits/Types\")
type __ember_Trait_T = feature_traits_Types.Default
export type Trait<T = __ember_Trait_T> = feature_traits.Trait<T>

local parts: { { any } } = { { \"the main module\", module }, { \"feature bin\", feature_bin }, { \"feature traits\", feature_traits } }
local merged: { [any]: any } = {}
local owners: { [any]: string } = {}
for _, part in parts do
\tlocal from: string, value: any = part[1], part[2]
\tif value == nil or value == true then
\t\tcontinue
\tend
\tif type(value) ~= \"table\" then
\t\terror(from .. \" returns a \" .. type(value) .. \", so the link file cannot merge it\")
\tend
\tfor key, field in pairs(value) do
\t\tif owners[key] ~= nil then
\t\t\terror(owners[key] .. \" and \" .. from .. \" both return the key \" .. tostring(key))
\t\tend
\t\towners[key] = from
\t\tmerged[key] = field
\tend
end
local meta = getmetatable(module :: any)
if type(meta) == \"table\" then
\tsetmetatable(merged, meta)
end
return (merged :: any) :: typeof(module) & typeof(feature_bin) & typeof(feature_traits)
"
        );
        // an instance-require tree requires each part by its chain
        let instance =
            link_contents_at("./.ember/acme_forge", "src", &main, RequireStyle::Instance);
        assert!(
            instance.contains(&format!(
                "local feature_bin = require({})\n",
                requires::instance_chain("./.ember/acme_forge/src/bin")
            )),
            "{instance}"
        );
        // no feature on, no types: the compact link of today
        assert_eq!(
            link_contents_at(
                "./.ember/acme_forge",
                "src",
                &Exports::default(),
                RequireStyle::String
            ),
            "return require(\"./.ember/acme_forge/src\")\n"
        );
        let _ = fs::remove_dir_all(&base);
    }

    /** a feature entry that returns nil, as an Alloy module with no
    exports does, loads for its effects. the merge skips it, and its type
    stays out of the intersection, where `nil` would leave no type. */
    #[test]
    fn a_feature_that_returns_nil_loads_and_adds_nothing() {
        let base = forge("nil-part");
        let manifest = fs::read_to_string(base.join("ember.toml")).unwrap();
        fs::write(
            base.join("ember.toml"),
            manifest.replace("lifecycles = []", "lifecycles = []\nhooks = []")
                + "\n[feature-files.hooks]\nentry = \"src/hooks\"\nfiles = [\"src/hooks\"]\n",
        )
        .unwrap();
        write_package(
            &base,
            "src/hooks/init.luau",
            "print(\"plugged in\") return nil\n",
        );
        let mut main = Exports::default();
        let enabled = ["bin".to_string(), "hooks".to_string()];
        main.features = feature_parts(&base, &enabled, &main, "acme/forge", &mut |_| {});
        let returns: Vec<_> = main
            .features
            .iter()
            .map(|part| (part.name.as_str(), part.returns_value))
            .collect();
        assert_eq!(returns, [("bin", true), ("hooks", false)]);
        let link = link_contents_at("./.ember/acme_forge", "src", &main, RequireStyle::String);
        assert!(
            link.contains("local feature_hooks = require(\"./.ember/acme_forge/src/hooks\")\n"),
            "{link}"
        );
        assert!(
            link.contains("\tif value == nil or value == true then\n\t\tcontinue\n\tend\n"),
            "{link}"
        );
        assert!(
            link.ends_with("return (merged :: any) :: typeof(module) & typeof(feature_bin)\n"),
            "{link}"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_return_of_nothing_is_no_value() {
        for (source, value) in [
            ("return nil\n", Some(false)),
            ("print(1)\nreturn\n", Some(false)),
            ("print(1)\n", Some(false)),
            ("return {}\n", Some(true)),
            ("return true\n", Some(true)),
            ("return nil, 1\n", Some(true)),
            ("return {\n", None),
        ] {
            assert_eq!(returns_value(source), value, "{source}");
        }
    }

    #[test]
    fn module_renames_touch_whole_names_only() {
        assert_eq!(
            rename_module("Types.A | MyTypes.B | Types.C", "Types", "f_Types"),
            "f_Types.A | MyTypes.B | f_Types.C"
        );
        assert_eq!(
            rename_module("{ x: Types.A }", "Types", "f_Types"),
            "{ x: f_Types.A }"
        );
    }
}
