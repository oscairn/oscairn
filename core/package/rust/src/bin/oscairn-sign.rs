// SPDX-License-Identifier: AGPL-3.0-or-later
//! oscairn-sign for package format 4 (RFC 0050; RFC 0049 step 2's Rust tool): packs a package
//! from its parts and signs it, the one-kind short forms, verify with its `part` lines, and the
//! format's own commands (key, build, archive, file, verify-file). It reads and writes format 4 only.
use oscairn_package::container::Container;
use oscairn_package::libraries::outside_libraries;
use oscairn_package::manifest::{AssetNeed, Build, Dependency, Item, Kind, Manifest, ModelsFor, OscairnRange, Part, Plugin};
use oscairn_package::read::{read, PartState, Selection};
use oscairn_package::rules::{known_platform, safe_path, PLATFORMS};
use oscairn_package::signing::{app_message, build_message, key_id, random, verify, write_private_file, Key, Signature};
use oscairn_package::space;
use oscairn_package::update;
use oscairn_package::write::{bundle_digest, files, sign_again, write};
use oscairn_package::{Error, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "usage:
  oscairn-sign key <key-file>
      make a key, readable only by you; prints its ID and public key
  oscairn-sign build <key-file> <format> <id> <version> <platform> <build>
      sign a plugin build, adding the signature to <build>.sig beside it and replacing this key's
      others there; <id> is a comma-separated list for a bundle holding several plugins, each
      signed, and each may be <id>@<version> for a plugin whose version is not <version>
  oscairn-sign archive <key-file> <package.olib>
      sign a package whole (library.sig), replacing any signature over it
  oscairn-sign app <key-file> <platform> <folder>
      sign one platform's build of an app (RFC 0022), the folder its app.json is in, adding the
      signature over its ID, appVersion, platform and digest to <folder>.sig beside it and
      replacing this key's others there
  oscairn-sign file <key-file> <file> <signature-file>
      sign a repository's file (its root, or its index key), writing <signature-file>
  oscairn-sign verify-file <file> <signature-file>
      check a repository file's signatures and say who signed it
  oscairn-sign package [--key <key-file>] --id <id> --name <name> --release <version>
                       [--license <spdx>] [--license-file <file>]... [--source <url> <commit-or-tag>]
                       [--package-dependency <package-id> <least-version>[..<max-version>]]... [--requires-oscairn <min>[..<max>]]
                       [--plugin <id>[@<version>] <name>]... [--build <platform>=<bundle>]... [--layouts <folder>] [--ui <id> <file>]...
                       [--allow-outside-libraries]
                       [--asset-dependency <library-id> <least-version>]... [--estimate <platform> <cpu> <memory-bytes>]...
                       [--opens-state-from <id> <version>]... [--sound-changes <id> <text>]...
                       [--assets <id> <version> <name> <folder>]... [--library <id> <version> <name> <folder> [--optional]]...
                       [--app <platform>=<folder>]...
                       <package.olib>
      pack a version 4 package (RFC 0050) and, with --key, sign it. Each --build is a part: a .clap
      bundle for a platform, holding every --plugin (its version the release unless given),
      each signed by the signatures in <bundle>.sig beside it; one loading libraries from outside
      the system and its bundle is refused unless --allow-outside-libraries. --ui gives a plugin its
      own UI (RFC 0048): <file> is the manifest's `ui` block, and each module it names for a --build's
      platform, at its path from <file>'s folder (ui/<platform>/...), is packed with its folder into
      that build's part; it must be a program loading only the system's libraries and its folder's
      (or --allow-outside-libraries), and a module for a platform with no --build is refused. Each plugin needs the
      asset libraries packed with --assets and those named by --asset-dependency. --assets packs a
      folder as an asset library under the package's license; --library packs a folder as a library
      part (its Performances/, Sounds/ and Setlists/ items listed from their info), optional when
      followed by --optional. Each --app is an app part: the folder its app.json is in, for a
      platform its app.json names a build for, signed by the signatures in <folder>.sig beside it.
      --license-file texts make the licenses part. --requires-oscairn names the Oscairn versions it
      installs on, and a dependency's ..<max-version> the newest it works with (each x.y.z); every
      package command takes both. The claim and estimate
      flags are oscairn-sign plugin-package's. The package is read back whole before it is kept
  oscairn-sign plugin-package [--key <key-file>] [--plugin <id> <name>]... [--layouts <folder>] [--ui <id> <file>]... [--allow-outside-libraries]
                              --license <spdx> [--license-file <file>]... [--source <url> <commit-or-tag>]
                              [--asset-dependency <library-id> <least-version>]... [--package-dependency <package-id> <least-version>[..<max-version>]]...
                              [--estimate <platform> <cpu> <memory-bytes>]... [--opens-state-from <id> <version>]... [--sound-changes <id> <text>]...
                              <package.olib> <format> <id> <version> <name> <platform>=<build>...
  oscairn-sign asset-package [--key <key-file>] --license <spdx> [--license-file <file>]... [--source <url> <commit-or-tag>]
                             [--package-dependency <package-id> <least-version>[..<max-version>]]... <package.olib> <library-id> <version> <name> <folder>
  oscairn-sign library-package [--key <key-file>] [--release <version>] [--license <spdx>] [--license-file <file>]...
                               [--source <url> <commit-or-tag>] [--package-dependency <package-id> <least-version>[..<max-version>]]... <package.olib> <id> <name> <folder>
      the one-kind forms of package, with version 3's arguments, writing version 4: a plugin
      package's release is its version, an asset package's its library's version, and a library
      package's --release (default 1) is its library's version too
  oscairn-sign verify [--into <folder>] [--platform <platform>] [--blobs <folder>]... <package>
      check a package (a .olib or a package folder) whole and say what it holds, one line each:
      \"archive <id> <signer>\", \"build <format> <id> <version> <platform> <signers>\" or
      \"absent <format> <id> <version> <platform>\" for each build, \"app <id> <version> <platform>
      <signers>\" for each app part read, \"part <kind> <id> <version>
      <platform> <listing sha256>\" (- for none) or \"absent-part <kind> <id> <version> <platform>
      <listing sha256>\" for each part, and \"outside <format> <id> <version> <platform> <problem>\"
      for what a build loads from outside the system and its bundle. With --platform, that
      platform's builds must be there. Blobs the package leaves out are looked for in each --blobs
      folder of <sha256> files. <folder>, which must not exist, is where it is staged (default: in
      the OS temp folder)
  oscairn-sign update <key-file> <device> <release> <update.oupdate> <name>=<file>...
      make a system update (RFC 0028) for the device profile <device>, holding each file of its
      system image under its name, signed; it is read back whole before it is kept
  oscairn-sign verify-update <update.oupdate> <device> <public-key>...
      check a system update whole, as <device> trusting those keys does: \"update <release> <device>
      <signer>\", then \"file <name> <sha256> <size>\" for each file
";

fn usage() -> ExitCode {
    eprint!("{USAGE}");
    ExitCode::from(2)
}

fn fail(why: impl Into<String>) -> Error {
    Error::Other(why.into())
}

/// An Oscairn key file: `oscairn-key-1`, then the 32-byte seed in hex, readable only by its owner.
fn load_key(file: &Path) -> Result<Key> {
    let meta = fs::metadata(file).map_err(|_| fail(format!("no key {}", file.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(fail(format!("the key {} can be read by others; make it readable only by you (chmod 600)", file.display())));
        }
    }
    #[cfg(windows)]
    if !oscairn_private_file::private_file(file) {
        return Err(fail(format!("the key {} can be read by others; make it readable only by you", file.display())));
    }
    if !meta.is_file() || meta.len() > 256 {
        return Err(fail(format!("not an Oscairn key: {}", file.display())));
    }
    let text = fs::read_to_string(file).map_err(|e| Error::io(e, file))?;
    let seed = text.strip_prefix("oscairn-key-1\n").and_then(|rest| rest.get(..64)).and_then(oscairn_package::signing::unhex::<32>);
    seed.map(|s| Key::from_seed(&s)).ok_or_else(|| fail(format!("not an Oscairn key: {}", file.display())))
}

/// A new key in `file`, which must not exist, readable and writable only by its owner (signing.cpp's makeKey).
fn make_key(file: &Path) -> Result<Key> {
    let mut seed = [0u8; 32];
    random(&mut seed).map_err(|_| fail("no source of randomness for a key"))?;
    let key = Key::from_seed(&seed);
    let mut contents = format!("oscairn-key-1\n{}\n", seed.iter().map(|b| format!("{b:02x}")).collect::<String>()).into_bytes();
    let wipe = |bytes: &mut [u8]| {
        bytes.fill(0);
        std::hint::black_box(bytes);
    };
    wipe(&mut seed);
    let result = (|| {
        if let Some(folder) = file.parent().filter(|f| !f.as_os_str().is_empty()) {
            fs::create_dir_all(folder).map_err(|e| Error::io(e, folder))?;
        }
        match write_private_file(file, &contents) {
            Some(true) => Ok(key),
            Some(false) => {
                let _ = fs::remove_file(file);
                Err(fail(format!("cannot write the key {}", file.display())))
            }
            None => Err(fail(format!("cannot make the key {} (it may exist already)", file.display()))),
        }
    })();
    wipe(&mut contents);
    result
}

/// The signatures in a `.sig` file beside a build: none when there is none.
fn read_signatures(file: &Path) -> Result<Vec<Signature>> {
    let Ok(meta) = fs::metadata(file) else { return Ok(Vec::new()) };
    if meta.len() > 64 * 1024 {
        return Err(fail(format!("a signature file too large: {}", file.display())));
    }
    oscairn_package::signing::signature_file(&fs::read(file).map_err(|e| Error::io(e, file))?).map_err(|e| fail(format!("{}: {e}", file.display())))
}

/// Copies a build or a folder's files (hidden ones aside) into `to`.
fn copy(from: &Path, to: &Path) -> Result<()> {
    if fs::symlink_metadata(from).map_err(|e| Error::io(e, from))?.is_file() {
        fs::copy(from, to).map_err(|e| Error::io(e, to))?;
        return Ok(());
    }
    for f in files(from)? {
        let target = to.join(&f);
        fs::create_dir_all(target.parent().unwrap_or(to)).map_err(|e| Error::io(e, &target))?;
        fs::copy(from.join(&f), &target).map_err(|e| Error::io(e, &target))?;
    }
    Ok(())
}

/// Validates a `--layouts` folder and collects its regular files (relative paths with `/`):
/// rejects missing paths, non-directories, symlinks, non-regular files, and unsafe paths.
fn collect_layouts(root: &Path) -> Result<Vec<String>> {
    let meta = fs::symlink_metadata(root).map_err(|_| fail(format!("no layouts folder {}", root.display())))?;
    if !meta.is_dir() {
        return Err(fail(format!("--layouts is not a folder (or is a link): {}", root.display())));
    }
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
        for entry in fs::read_dir(dir).map_err(|e| Error::io(e, dir))? {
            let entry = entry.map_err(|e| Error::io(e, dir))?;
            let path = entry.path();
            let kind = entry.file_type().map_err(|e| Error::io(e, &path))?;
            if kind.is_symlink() {
                return Err(fail(format!("a link in layouts folder: {}", path.display())));
            }
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            if kind.is_dir() {
                walk(root, &path, out)?;
            } else if kind.is_file() {
                let relative = path.strip_prefix(root).unwrap_or(&path);
                let name = relative.to_str().ok_or_else(|| fail(format!("a layout file name that is not UTF-8: {}", path.display())))?;
                let normalized = name.replace('\\', "/");
                if !safe_path(&normalized) {
                    return Err(fail(format!("an unsafe path in layouts folder: {normalized}")));
                }
                out.push(normalized);
            } else {
                return Err(fail(format!("a non-regular file in layouts folder: {}", path.display())));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(root, root, &mut out)?;
    out.sort_by(|a, b| a.split('/').cmp(b.split('/')));
    Ok(out)
}

/// A folder removed when dropped.
struct Scratch(PathBuf);
impl Scratch {
    fn new(what: &str) -> Scratch {
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        Scratch(std::env::temp_dir().join(format!("oscairn-{what}-{}-{n}", std::process::id())))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
struct Spec {
    key: Option<Key>,
    id: String,
    name: String,
    release: String,
    license: String,
    source: (String, String),
    license_files: Vec<PathBuf>,
    requires_oscairn: Option<OscairnRange>,
    dependencies: Vec<Dependency>,
    models_for: Option<ModelsFor>,
    plugins: Vec<(String, String)>, // <id>[@<version>], name
    builds: Vec<(String, PathBuf)>,
    layouts: Option<PathBuf>,
    uis: Vec<(String, PathBuf)>,  // plugin ID, its `ui` block's file
    apps: Vec<(String, PathBuf)>, // platform, folder
    allow_outside: bool,
    asset_needs: Vec<AssetNeed>,
    estimates: Vec<(String, f64, u64)>,
    opens_from: Vec<(String, String)>,
    sound_changes: Vec<(String, String)>,
    assets: Vec<(String, String, String, PathBuf)>,
    libraries: Vec<(String, String, String, PathBuf, bool)>,
    part_licenses: Vec<(String, String)>,         // selector, license
    part_sources: Vec<(String, String, String)>,  // selector, url, revision
}

/// A part's selector for --part-license and --part-source: build:<platform>, assets:<ID>, library:<ID> or
/// app:<ID>:<platform>.
fn selector(p: &Part) -> String {
    match p.kind {
        Kind::Build => format!("build:{}", p.platform),
        Kind::Assets => format!("assets:{}", p.id),
        Kind::Library => format!("library:{}", p.id),
        Kind::Licenses => String::new(),
        Kind::App => format!("app:{}:{}", p.id, p.platform),
    }
}

/// `<least>[..<newest>]`, the newest empty when not given.
fn range(text: &str) -> (String, String) {
    text.split_once("..").map_or((text.to_owned(), String::new()), |(a, b)| (a.to_owned(), b.to_owned()))
}

/// Reads the options every package command shares; returns the arguments left, or None for a usage error.
fn options(args: &[String], spec: &mut Spec, extra: &[&str]) -> Result<Option<Vec<String>>> {
    let mut rest: &[String] = args;
    let take = |rest: &mut &[String], n: usize| -> Option<Vec<String>> {
        let got = rest.get(1..=n)?.to_vec();
        *rest = rest.get(n + 1..).unwrap_or_default();
        Some(got)
    };
    while let Some(flag) = rest.first().filter(|a| a.starts_with("--")).cloned() {
        let shared = ["--key", "--license", "--license-file", "--source", "--package-dependency", "--models-for", "--requires-oscairn"];
        if !shared.contains(&flag.as_str()) && !extra.contains(&flag.as_str()) {
            return Ok(None);
        }
        let n = match flag.as_str() {
            "--allow-outside-libraries" | "--optional" => 0,
            "--source" | "--package-dependency" | "--plugin" | "--ui" | "--asset-dependency" | "--opens-state-from" | "--sound-changes" | "--part-license" => 2,
            "--part-source" => 3,
            "--estimate" => 3,
            "--assets" => 4,
            "--library" => 4,
            _ => 1,
        };
        let Some(v) = take(&mut rest, n) else { return Ok(None) };
        let at = |i: usize| v.get(i).cloned().unwrap_or_default();
        match flag.as_str() {
            "--key" => spec.key = Some(load_key(Path::new(&at(0)))?),
            "--license" => spec.license = at(0),
            "--license-file" => spec.license_files.push(at(0).into()),
            "--source" => spec.source = (at(0), at(1)),
            "--package-dependency" => {
                let (version, max_version) = range(&at(1));
                spec.dependencies.push(Dependency { id: at(0), version, max_version, repository: String::new() });
            }
            "--requires-oscairn" => {
                let (min, max) = range(&at(0));
                spec.requires_oscairn = Some(OscairnRange { min, max });
            }
            "--models-for" => {
                let raw = at(0);
                let (id, version) = raw.split_once('@').map_or((raw.clone(), String::new()), |(i, v)| (i.to_owned(), v.to_owned()));
                spec.models_for = Some(ModelsFor { id, version });
            }
            "--id" => spec.id = at(0),
            "--name" => spec.name = at(0),
            "--release" => spec.release = at(0),
            "--plugin" => spec.plugins.push((at(0), at(1))),
            "--build" | "--app" => {
                let Some((platform, path)) = at(0).split_once('=').map(|(p, b)| (p.to_owned(), PathBuf::from(b))) else { return Ok(None) };
                if flag == "--app" { &mut spec.apps } else { &mut spec.builds }.push((platform, path));
            }
            "--layouts" => spec.layouts = Some(at(0).into()),
            "--ui" => spec.uis.push((at(0), at(1).into())),
            "--allow-outside-libraries" => spec.allow_outside = true,
            "--asset-dependency" => spec.asset_needs.push(AssetNeed { id: at(0), version: at(1) }),
            "--estimate" => {
                let (Ok(cpu), Ok(memory)) = (at(1).parse(), at(2).parse()) else {
                    return Err(fail(format!("an estimate that is not a number: {}", v.join(" "))));
                };
                spec.estimates.push((at(0), cpu, memory));
            }
            "--opens-state-from" => spec.opens_from.push((at(0), at(1))),
            "--sound-changes" => spec.sound_changes.push((at(0), at(1))),
            "--part-license" => spec.part_licenses.push((at(0), at(1))),
            "--part-source" => spec.part_sources.push((at(0), at(1), at(2))),
            "--assets" => spec.assets.push((at(0), at(1), at(2), at(3).into())),
            "--library" => spec.libraries.push((at(0), at(1), at(2), at(3).into(), false)),
            "--optional" => match spec.libraries.last_mut() {
                Some(l) => l.4 = true,
                None => return Ok(None),
            },
            _ => return Ok(None),
        }
    }
    Ok(Some(rest.to_vec()))
}

/// The items of a library folder: each built-in Performances/, Sounds/ and Setlists/ folder holding
/// its document, and each Items/<type-id>/<entry>/ folder holding a JSON document with `format` and
/// `info.{id,name}`, by the ID and name in the document's info.
fn items(folder: &Path) -> Result<Vec<Item>> {
    let mut out = Vec::new();
    for (top, kind, document) in
        [("Performances", "performance", "performance.json"), ("Sounds", "sound", "sound.json"), ("Setlists", "setlist", "setlist.json")]
    {
        let Ok(entries) = fs::read_dir(folder.join(top)) else { continue };
        let mut names: Vec<String> =
            entries.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| !n.starts_with('.')).collect();
        names.sort();
        for name in names {
            let doc = folder.join(top).join(&name).join(document);
            let Ok(text) = fs::read(&doc) else { continue };
            let v: serde_json::Value = serde_json::from_slice(&text).map_err(|e| fail(format!("{}: {e}", doc.display())))?;
            let field = |k: &str| v.get("info").and_then(|i| i.get(k)).and_then(serde_json::Value::as_str);
            let (Some(id), Some(item_name)) = (field("id"), field("name")) else { return Err(fail(format!("{} has no info.id and info.name", doc.display()))) };
            out.push(Item { kind: kind.into(), id: id.into(), name: item_name.into(), path: format!("{top}/{name}"), signatures: Vec::new() });
        }
    }
    if let Ok(type_dirs) = fs::read_dir(folder.join("Items")) {
        let mut type_ids: Vec<String> = type_dirs
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| !n.starts_with('.'))
            .collect();
        type_ids.sort();
        for type_id in type_ids {
            if !oscairn_package::rules::plain_id(&type_id) || !type_id.contains('.') {
                return Err(fail(format!("Items/{type_id}: not a valid item type ID")));
            }
            let Ok(entries) = fs::read_dir(folder.join("Items").join(&type_id)) else { continue };
            let mut names: Vec<String> = entries
                .filter_map(|e| e.ok())
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| !n.starts_with('.'))
                .collect();
            names.sort();
            for name in names {
                let entry_dir = folder.join("Items").join(&type_id).join(&name);
                let Ok(files) = fs::read_dir(&entry_dir) else { continue };
                let mut json_files: Vec<String> = files
                    .filter_map(|e| e.ok())
                    .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| !n.starts_with('.') && n.ends_with(".json"))
                    .collect();
                json_files.sort();
                let mut found: Option<(String, String)> = None;
                for jf in json_files {
                    let doc = entry_dir.join(&jf);
                    let Ok(text) = fs::read(&doc) else { continue };
                    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&text) else { continue };
                    if v.get("format").and_then(serde_json::Value::as_str).is_none() {
                        continue;
                    }
                    let field = |k: &str| v.get("info").and_then(|i| i.get(k)).and_then(serde_json::Value::as_str);
                    if let (Some(id), Some(item_name)) = (field("id"), field("name")) {
                        if found.is_some() {
                            return Err(fail(format!("Items/{type_id}/{name} has more than one item document")));
                        }
                        found = Some((id.into(), item_name.into()));
                    }
                }
                let Some((id, item_name)) = found else {
                    return Err(fail(format!("Items/{type_id}/{name} has no JSON document with format, info.id and info.name")));
                };
                out.push(Item { kind: type_id.clone(), id, name: item_name, path: format!("Items/{type_id}/{name}"), signatures: Vec::new() });
            }
        }
    }
    Ok(out)
}

/// An app's folder: its ID, version and name from its app.json, which must name a build for `platform` that is there.
fn app_folder(folder: &Path, platform: Option<&str>) -> Result<(String, String, String)> {
    let file = folder.join("app.json");
    let bytes = match fs::metadata(&file) {
        Ok(m) if m.is_file() && m.len() <= 256 * 1024 => fs::read(&file).map_err(|e| Error::io(e, &file))?,
        _ => return Err(fail(format!("no app.json of at most 256 KiB in {}", folder.display()))),
    };
    let v: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| fail(format!("{}: {e}", file.display())))?;
    let field = |k: &str| v.get(k).and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
    if v.get("format").and_then(serde_json::Value::as_str) != Some("oscairn.app") {
        return Err(fail(format!("{} is not an app manifest (format oscairn.app)", file.display())));
    }
    if let Some(platform) = platform {
        let build = v.get("builds").and_then(|b| b.get(platform)).and_then(serde_json::Value::as_str).unwrap_or_default();
        if build.is_empty() || !folder.join(build).is_file() {
            return Err(fail(format!("{} names no {platform} build that is in its folder", file.display())));
        }
    }
    Ok((field("id"), field("appVersion"), field("name")))
}

/// Whether `s` is over this app folder as another platform's build: one folder may be several platforms' builds, each
/// signed apart, its signatures in the one `.sig` beside it.
fn over_another_platform(s: &Signature, id: &str, version: &str, platform: &str, digest: &str) -> bool {
    PLATFORMS.iter().any(|p| *p != platform && verify(s, &app_message(id, version, p, digest)))
}

fn empty_part(kind: Kind) -> Part {
    Part {
        kind,
        optional: false,
        listing: String::new(),
        listing_size: 0,
        installed: 0,
        platform: String::new(),
        id: String::new(),
        version: String::new(),
        name: String::new(),
        license: String::new(),
        source_url: String::new(),
        source_revision: String::new(),
        builds: Vec::new(),
        items: Vec::new(),
        sha256: String::new(),
        signatures: Vec::new(),
    }
}

/// Packs `spec` into `out`, reads it back whole, and says what it packed.
fn pack(out: &Path, spec: Spec) -> Result<()> {
    let scratch = Scratch::new("pack");
    fs::create_dir_all(&scratch.0).map_err(|e| Error::io(e, &scratch.0))?;
    let mut m = Manifest {
        id: spec.id.clone(),
        name: spec.name.clone(),
        release: spec.release.clone(),
        license: spec.license.clone(),
        source_url: spec.source.0.clone(),
        source_revision: spec.source.1.clone(),
        requires_oscairn: spec.requires_oscairn.clone(),
        dependencies: spec.dependencies.clone(),
        models_for: spec.models_for.clone(),
        plugins: Vec::new(),
        parts: Vec::new(),
    };
    let mut folders = Vec::new();
    if let Some((_, b)) = spec.builds.iter().find(|(_, b)| b.extension().is_some_and(|e| e == "lv2")) {
        return Err(fail(format!("a package carries no LV2 plugin, which is installed on each device by hand: {}", b.display())));
    }
    if !spec.builds.is_empty() && spec.plugins.is_empty() {
        return Err(fail("each --build holds the plugins --plugin names: name at least one"));
    }
    let mut needs = spec.asset_needs.clone();
    needs.extend(spec.assets.iter().map(|(id, version, _, _)| AssetNeed { id: id.clone(), version: version.clone() }));
    for (each, name) in &spec.plugins {
        let (id, version) = each.rsplit_once('@').map_or((each.clone(), spec.release.clone()), |(i, v)| (i.to_owned(), v.to_owned()));
        let find = |list: &[(String, String)]| list.iter().find(|(p, _)| *p == id).map(|(_, v)| v.clone()).unwrap_or_default();
        m.plugins.push(Plugin {
            format: "clap".into(),
            id: id.clone(),
            version,
            name: name.clone(),
            opens_state_from: find(&spec.opens_from),
            sound_changes: find(&spec.sound_changes),
            assets: needs.clone(),
            ui: None,
        });
    }
    for (id, _) in spec.opens_from.iter().chain(&spec.sound_changes) {
        if !m.plugins.iter().any(|p| &p.id == id) {
            return Err(fail(format!("a claim for {id}, which the package does not hold")));
        }
    }
    // Each plugin's own UI, its modules found from its file's folder.
    let mut ui_roots = Vec::new();
    for (id, file) in &spec.uis {
        let Some(p) = m.plugins.iter_mut().find(|p| &p.id == id).filter(|p| p.ui.is_none()) else {
            return Err(fail(format!("--ui for {id}, which the package does not hold or has a --ui for already")));
        };
        let text = fs::read(file).map_err(|e| Error::io(e, file))?;
        p.ui = Some(oscairn_package::ui::read(&text, id)?);
        ui_roots.push((id.clone(), file.parent().unwrap_or(Path::new(".")).to_owned()));
    }
    let layout_files = match &spec.layouts {
        Some(dir) => Some((dir.as_path(), collect_layouts(dir)?)),
        None => None,
    };
    let mut outside = Vec::new();
    for (n, (platform, bundle)) in spec.builds.iter().enumerate() {
        if !known_platform(platform) {
            return Err(fail(format!("unknown platform {platform}; one of linux-arm64, linux-x86_64, macos-arm64, macos-x86_64, windows-x86_64")));
        }
        let leaf = bundle.file_name().map(|f| f.to_string_lossy().into_owned()).ok_or_else(|| fail(format!("no build {}", bundle.display())))?;
        let digest = bundle_digest(bundle).map_err(|_| fail(format!("no build {}", bundle.display())))?;
        // Libraries from outside the system and the bundle are not on the device it installs on.
        outside.extend(outside_libraries(bundle)?.into_iter().map(|p| format!("{platform} {p}")));
        if !outside.is_empty() && !spec.allow_outside {
            return Err(fail(format!(
                "the build loads libraries from outside the system and its bundle, which a device does not have:\n  {}\nbundle them (or link them statically), or pack it anyway with --allow-outside-libraries",
                outside.join("\n  ")
            )));
        }
        // The bundle is packed once for every plugin it holds; each signature goes to the plugin it is over.
        let sig_file = PathBuf::from(format!("{}.sig", bundle.display()));
        let signatures = read_signatures(&sig_file)?;
        let mut part = empty_part(Kind::Build);
        part.platform = platform.clone();
        let (cpu, memory) = spec.estimates.iter().find(|e| &e.0 == platform).map_or((0.0, 0), |e| (e.1, e.2));
        for p in &m.plugins {
            let message = build_message(&p.format, &p.id, &p.version, platform, &digest);
            let mine: Vec<Signature> = signatures.iter().filter(|s| verify(s, &message)).cloned().collect();
            part.builds.push(Build {
                format: p.format.clone(),
                id: p.id.clone(),
                version: p.version.clone(),
                path: leaf.clone(),
                sha256: digest.clone(),
                signatures: mine,
                cpu,
                memory,
            });
        }
        if let Some(s) = signatures.iter().find(|s| !part.builds.iter().any(|b| b.signatures.contains(s))) {
            return Err(fail(format!(
                "a signature in {} by {} is not over this build of any --plugin (a preset-discovery provider is not a plugin, and is not signed)",
                sig_file.display(),
                key_id(&s.key)
            )));
        }
        let folder = scratch.0.join(format!("build-{n}"));
        fs::create_dir_all(&folder).map_err(|e| Error::io(e, &folder))?;
        copy(bundle, &folder.join(&leaf))?;
        // Each UI module for this platform, with its folder (RFC 0048): a program loading only what a device has.
        for p in &m.plugins {
            let (Some(ui), Some((_, root))) = (&p.ui, ui_roots.iter().find(|(id, _)| *id == p.id)) else { continue };
            let Some(module) = ui.module(platform).and_then(|i| ui.modules.get(i)) else { continue };
            let at = module.path.replace("{platform}", platform);
            let problems = oscairn_package::ui::module_problems(root, &at).map_err(|e| fail(format!("{e} (from {})", root.display())))?;
            outside.extend(problems.into_iter().map(|p| format!("{platform} {p}")));
            if !outside.is_empty() && !spec.allow_outside {
                return Err(fail(format!(
                    "the UI module loads libraries from outside the system and its folder, which a device does not have:\n  {}\nbundle them (or link them statically), or pack it anyway with --allow-outside-libraries",
                    outside.join("\n  ")
                )));
            }
            let dir = at.rsplit_once('/').map_or("", |(d, _)| d);
            if folder.join(dir).exists() {
                return Err(fail(format!("two UI modules in one folder of the {platform} build: {dir}")));
            }
            copy(&root.join(dir), &folder.join(dir))?;
        }
        if let Some((layouts_root, files)) = &layout_files {
            let dest = folder.join("Layouts");
            for rel in files {
                let target = dest.join(rel);
                fs::create_dir_all(target.parent().unwrap_or(&dest)).map_err(|e| Error::io(e, &target))?;
                fs::copy(layouts_root.join(rel), &target).map_err(|e| Error::io(e, &target))?;
            }
        }
        m.parts.push(part);
        folders.push(folder);
    }
    for (id, version, name, folder) in &spec.assets {
        let mut part = empty_part(Kind::Assets);
        (part.id, part.version, part.name, part.license) = (id.clone(), version.clone(), name.clone(), spec.license.clone());
        m.parts.push(part);
        folders.push(folder.clone());
    }
    for (id, version, name, folder, optional) in &spec.libraries {
        let mut part = empty_part(Kind::Library);
        (part.id, part.version, part.name, part.optional) = (id.clone(), version.clone(), name.clone(), *optional);
        part.items = items(folder)?;
        m.parts.push(part);
        folders.push(folder.clone());
    }
    for (platform, folder) in &spec.apps {
        if !known_platform(platform) {
            return Err(fail(format!("unknown platform {platform}; one of linux-arm64, linux-x86_64, macos-arm64, macos-x86_64, windows-x86_64")));
        }
        let mut part = empty_part(Kind::App);
        (part.id, part.version, part.name) = app_folder(folder, Some(platform))?;
        part.platform = platform.clone();
        part.sha256 = bundle_digest(folder)?;
        let sig_file = PathBuf::from(format!("{}.sig", folder.display()));
        let message = app_message(&part.id, &part.version, &part.platform, &part.sha256);
        for s in read_signatures(&sig_file)? {
            if verify(&s, &message) {
                part.signatures.push(s);
            } else if !over_another_platform(&s, &part.id, &part.version, platform, &part.sha256) {
                return Err(fail(format!("a signature in {} by {} is not over this build of the app", sig_file.display(), key_id(&s.key))));
            }
        }
        m.parts.push(part);
        folders.push(folder.clone());
    }
    if !spec.license_files.is_empty() {
        let folder = scratch.0.join("licenses");
        fs::create_dir_all(&folder).map_err(|e| Error::io(e, &folder))?;
        for f in &spec.license_files {
            let to = folder.join(f.file_name().unwrap_or_default());
            if !f.is_file() {
                return Err(fail(format!("no license file {}", f.display())));
            }
            if to.exists() {
                return Err(fail(format!("two license files named {}", to.file_name().unwrap_or_default().to_string_lossy())));
            }
            fs::copy(f, &to).map_err(|e| Error::io(e, &to))?;
        }
        m.parts.push(empty_part(Kind::Licenses));
        folders.push(folder);
    }
    // A part's own license and source (RFC 0050): each named part must exist, and the read back below checks them.
    for key in spec.part_licenses.iter().map(|x| &x.0).chain(spec.part_sources.iter().map(|x| &x.0)) {
        if !m.parts.iter().any(|p| &selector(p) == key) {
            return Err(fail(format!("--part-license or --part-source names no part: {key}")));
        }
    }
    for part in m.parts.iter_mut() {
        let key = selector(part);
        if let Some((_, license)) = spec.part_licenses.iter().find(|x| x.0 == key) {
            part.license = license.clone();
        }
        if let Some((_, url, revision)) = spec.part_sources.iter().find(|x| x.0 == key) {
            (part.source_url, part.source_revision) = (url.clone(), revision.clone());
        }
    }
    write(out, &m, &folders, spec.key.as_ref())?;
    // Read back whole, every part, as a device and the repository read it.
    let optional = spec.libraries.iter().filter(|l| l.4).map(|l| l.0.clone()).collect();
    let back = Container::open(out).and_then(|c| read(&c, &scratch.0.join("read"), &Selection { optional, ..Selection::default() }));
    let p = match back {
        Ok(p) => p,
        Err(e) => {
            let _ = fs::remove_file(out);
            return Err(e);
        }
    };
    let signed = spec.key.as_ref().map_or(String::new(), |k| format!(", signed by {}", key_id(&k.public_key())));
    println!("packed {} {} with {} parts{signed}", p.manifest.id, p.manifest.release, p.manifest.parts.len());
    if spec.key.is_none() && (!spec.opens_from.is_empty() || !spec.sound_changes.is_empty()) {
        println!("the claim is signed by --key only: without it no device keeps the claim");
    }
    for o in outside {
        println!("packed with --allow-outside-libraries, loading from outside the system and its bundle: {o}");
    }
    Ok(())
}

fn signers(list: &[Signature]) -> String {
    if list.is_empty() {
        return "unsigned".into();
    }
    list.iter().map(|s| key_id(&s.key)).collect::<Vec<_>>().join(",")
}

fn dash(s: &str) -> &str {
    if s.is_empty() {
        "-"
    } else {
        s
    }
}

fn verify_command(args: &[String]) -> Result<Option<()>> {
    let (mut into, mut platform, mut stores) = (None, None, Vec::new());
    let mut rest = args;
    while let [flag, value, more @ ..] = rest {
        match flag.as_str() {
            "--into" => into = Some(PathBuf::from(value)),
            "--platform" if known_platform(value) => platform = Some(value.clone()),
            "--blobs" => stores.push(PathBuf::from(value)),
            _ => break,
        }
        rest = more;
    }
    let [package] = rest else { return Ok(None) };
    let scratch = Scratch::new("verify");
    let into = into.unwrap_or_else(|| scratch.0.clone());
    let mut c = Container::open(Path::new(package))?;
    for s in stores {
        c = c.with_store(s);
    }
    // The room free where it stages, as the installers check it: the folder's parent, as the staging folder is new.
    let parent = into.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let p = read(&c, &into, &Selection { platform, room: space::available(parent), ..Selection::default() })?;
    let mut lines = vec![format!("archive {} {}", p.manifest.id, p.signer())];
    let mut outside = Vec::new();
    for (part, state) in p.manifest.parts.iter().zip(&p.parts) {
        let what = format!("{} {} {} {} {}", part.kind.name(), dash(&part.id), dash(&part.version), dash(&part.platform), part.listing);
        match state {
            PartState::Read { root, .. } => {
                lines.push(format!("part {what}"));
                for b in &part.builds {
                    lines.push(format!("build {} {} {} {} {}", b.format, b.id, b.version, part.platform, signers(&b.signatures)));
                }
                if part.kind == Kind::App {
                    lines.push(format!("app {} {} {} {}", part.id, part.version, part.platform, signers(&part.signatures)));
                }
                if let Some(b) = part.builds.first() {
                    for problem in outside_libraries(&root.join(&b.path))? {
                        for b in &part.builds {
                            outside.push(format!("outside {} {} {} {} {problem}", b.format, b.id, b.version, part.platform));
                        }
                    }
                }
            }
            PartState::Absent => {
                lines.push(format!("absent-part {what}"));
                for b in &part.builds {
                    lines.push(format!("absent {} {} {} {}", b.format, b.id, b.version, part.platform));
                }
            }
        }
    }
    let _ = fs::remove_dir_all(&into);
    for l in lines.iter().chain(&outside) {
        println!("{l}");
    }
    Ok(Some(()))
}

/// Writes a signature file as the C++ does: `[{"key":…,"signature":…},…]` and a newline, beside it first.
fn write_signatures(file: &Path, list: &[Signature]) -> Result<()> {
    let text = format!("[{}]\n", list.iter().map(|s| format!("{{\"key\":\"{}\",\"signature\":\"{}\"}}", s.key, s.signature)).collect::<Vec<_>>().join(","));
    let partial = file.with_file_name(format!(".{}.partial", file.file_name().unwrap_or_default().to_string_lossy()));
    fs::write(&partial, text).map_err(|e| Error::io(e, &partial))?;
    fs::rename(&partial, file).map_err(|e| Error::io(e, file))
}

/// A repository's file (its root, or its index key), whole: a few kilobytes.
fn repository_file(file: &Path) -> Result<Vec<u8>> {
    match fs::metadata(file) {
        Ok(m) if m.is_file() && m.len() <= 64 << 20 => fs::read(file).map_err(|e| Error::io(e, file)),
        _ => Err(fail(format!("no file, or one over 64 MiB: {}", file.display()))),
    }
}

fn run(args: &[String]) -> Result<Option<()>> {
    let Some((command, args)) = args.split_first() else { return Ok(None) };
    let mut spec = Spec::default();
    let claims = ["--estimate", "--opens-state-from", "--sound-changes", "--asset-dependency", "--allow-outside-libraries", "--plugin", "--layouts", "--ui"];
    match command.as_str() {
        "build" => {
            let [key, format, ids, version, platform, build] = args else { return Ok(None) };
            let k = load_key(Path::new(key))?;
            if !known_platform(platform) {
                return Err(fail(format!("unknown platform {platform}; one of linux-arm64, linux-x86_64, macos-arm64, macos-x86_64, windows-x86_64")));
            }
            let digest = bundle_digest(Path::new(build)).map_err(|_| fail(format!("no build {build}")))?;
            let sig_file = PathBuf::from(format!("{build}.sig"));
            let mut list = read_signatures(&sig_file)?;
            list.retain(|s| s.key != k.public_key()); // this key's again, over this build
                                                      // Several IDs, comma-separated: each plugin a bundle holds, signed together so none drops another's.
            let mut signed = Vec::new();
            for each in ids.split(',') {
                let (id, v) = each.rsplit_once('@').unwrap_or((each, version));
                if id.is_empty() || v.is_empty() {
                    return Ok(None);
                }
                list.push(k.sign(&build_message(format, id, v, platform, &digest)));
                signed.push(format!("signed {format} {id} {v} {platform} {digest} by {}", key_id(&k.public_key())));
            }
            write_signatures(&sig_file, &list)?;
            println!("{}", signed.join("\n"));
            Ok(Some(()))
        }
        "key" => {
            let [file] = args else { return Ok(None) };
            let k = make_key(Path::new(file))?;
            println!("key {} {}", key_id(&k.public_key()), k.public_key());
            Ok(Some(()))
        }
        "archive" => {
            let [key, archive] = args else { return Ok(None) };
            let k = load_key(Path::new(key))?;
            sign_again(Path::new(archive), &k)?;
            println!("signed {archive} by {}", key_id(&k.public_key()));
            Ok(Some(()))
        }
        "app" => {
            let [key, platform, folder] = args else { return Ok(None) };
            let (k, folder) = (load_key(Path::new(key))?, Path::new(folder));
            if !known_platform(platform) {
                return Err(fail(format!("unknown platform {platform}; one of linux-arm64, linux-x86_64, macos-arm64, macos-x86_64, windows-x86_64")));
            }
            let (id, version, _) = app_folder(folder, Some(platform))?;
            let digest = bundle_digest(folder)?;
            let sig_file = PathBuf::from(format!("{}.sig", folder.display()));
            let mut list = read_signatures(&sig_file)?;
            // This key's again, over this build for this platform; its signatures of the same folder for others stay.
            list.retain(|s| s.key != k.public_key() || over_another_platform(s, &id, &version, platform, &digest));
            list.push(k.sign(&app_message(&id, &version, platform, &digest)));
            write_signatures(&sig_file, &list)?;
            println!("signed app {id} {version} {platform} {digest} by {}", key_id(&k.public_key()));
            Ok(Some(()))
        }
        "file" => {
            let [key, file, sig] = args else { return Ok(None) };
            let k = load_key(Path::new(key))?;
            let s = k.sign(&oscairn_package::signing::index_message(&repository_file(Path::new(file))?));
            write_signatures(Path::new(sig), &[s])?;
            println!("signed {file} by {}", key_id(&k.public_key()));
            Ok(Some(()))
        }
        "verify-file" => {
            let [file, sig] = args else { return Ok(None) };
            let message = oscairn_package::signing::index_message(&repository_file(Path::new(file))?);
            let list = read_signatures(Path::new(sig))?;
            if list.is_empty() {
                return Err(fail(format!("no signature in {sig}")));
            }
            if let Some(s) = list.iter().find(|s| !verify(s, &message)) {
                return Err(fail(format!("a signature by {} does not verify", key_id(&s.key))));
            }
            for s in &list {
                println!("file {} {}", key_id(&s.key), s.key);
            }
            Ok(Some(()))
        }
        "verify" => verify_command(args),
        "update" => {
            let [key, device, release, out, files @ ..] = args else { return Ok(None) };
            let Some(files) = files.iter().map(|f| f.split_once('=').map(|(n, p)| (n.to_owned(), PathBuf::from(p)))).collect::<Option<Vec<_>>>() else {
                return Ok(None);
            };
            let k = load_key(Path::new(key))?;
            let m = update::write(Path::new(out), release, device, &files, &k)?;
            println!("packed update {release} for {device} with {} files, signed by {}", m.files.len(), key_id(&k.public_key()));
            Ok(Some(()))
        }
        "verify-update" => {
            let [file, device, keys @ ..] = args else { return Ok(None) };
            if keys.is_empty() {
                return Ok(None);
            }
            let u = update::Update::open(Path::new(file), device, keys)?;
            u.check()?;
            println!("update {} {} {}", u.manifest.release, u.manifest.device, key_id(&u.key));
            for f in &u.manifest.files {
                println!("file {} {} {}", f.name, f.sha256, f.size);
            }
            Ok(Some(()))
        }
        "package" => {
            let extra: Vec<&str> = claims.iter().copied().chain(["--id", "--name", "--release", "--build", "--app", "--assets", "--library", "--optional", "--part-license", "--part-source"]).collect();
            let Some(rest) = options(args, &mut spec, &extra)? else { return Ok(None) };
            let [out] = rest.as_slice() else { return Ok(None) };
            pack(Path::new(out), spec).map(Some)
        }
        "plugin-package" => {
            let Some(rest) = options(args, &mut spec, &claims)? else { return Ok(None) };
            let [out, format, id, version, name, builds @ ..] = rest.as_slice() else { return Ok(None) };
            if builds.is_empty() {
                return Ok(None);
            }
            (spec.id, spec.name, spec.release) = (id.clone(), name.clone(), version.clone());
            if spec.plugins.is_empty() {
                spec.plugins.push((id.clone(), name.clone()));
            }
            for b in builds {
                let Some((platform, bundle)) = b.split_once('=') else { return Ok(None) };
                if format != "clap" || !bundle.ends_with(".clap") {
                    return Err(fail(format!("a plugin package holds CLAP plugins, each a .clap bundle, not {format}: {bundle}")));
                }
                spec.builds.push((platform.to_owned(), bundle.into()));
            }
            pack(Path::new(out), spec).map(Some)
        }
        "asset-package" => {
            let Some(rest) = options(args, &mut spec, &[])? else { return Ok(None) };
            let [out, id, version, name, folder] = rest.as_slice() else { return Ok(None) };
            (spec.id, spec.name, spec.release) = (id.clone(), name.clone(), version.clone());
            spec.assets.push((id.clone(), version.clone(), name.clone(), folder.into()));
            pack(Path::new(out), spec).map(Some)
        }
        "library-package" => {
            let Some(rest) = options(args, &mut spec, &["--release"])? else { return Ok(None) };
            let [out, id, name, folder] = rest.as_slice() else { return Ok(None) };
            if spec.release.is_empty() {
                spec.release = "1".into();
            }
            (spec.id, spec.name) = (id.clone(), name.clone());
            spec.libraries.push((id.clone(), spec.release.clone(), name.clone(), folder.into(), false));
            pack(Path::new(out), spec).map(Some)
        }
        _ => Ok(None),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(Some(())) => ExitCode::SUCCESS,
        Ok(None) => usage(),
        Err(e) => {
            eprintln!("oscairn-sign: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_scans_custom_items_under_items_type_id() -> std::result::Result<(), Box<dyn std::error::Error>> {
        let dir = Scratch::new("items-test");
        let entry = dir.0.join("Items/org.oscairn.va.model/Yamaha AN-X.omodel");
        fs::create_dir_all(&entry)?;
        fs::write(
            entry.join("model.json"),
            r#"{"format":"org.oscairn.va.model","version":1,"info":{"id":"a1b2c3d4e5f60718","name":"Yamaha AN-X"}}"#,
        )?;
        let got = items(&dir.0)?;
        assert_eq!(got.len(), 1);
        let item = got.first().ok_or("missing item")?;
        assert_eq!(item.kind, "org.oscairn.va.model");
        assert_eq!(item.id, "a1b2c3d4e5f60718");
        assert_eq!(item.name, "Yamaha AN-X");
        assert_eq!(item.path, "Items/org.oscairn.va.model/Yamaha AN-X.omodel");

        // Duplicate item document in same folder must fail loudly.
        fs::write(
            entry.join("other.json"),
            r#"{"format":"org.oscairn.va.model","version":1,"info":{"id":"1111111111111111","name":"Dup"}}"#,
        )?;
        assert!(items(&dir.0).is_err());
        Ok(())
    }
}
