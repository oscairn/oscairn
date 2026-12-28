// SPDX-License-Identifier: AGPL-3.0-or-later
//! The manifest, `library.json`, format `oscairn.package` version 4 (RFC 0050, "The manifest"):
//! its fields and every rule on them that needs nothing but the manifest.
use crate::json::{Obj, Value};
use crate::rules::{copyleft, dotted_version, is_hidden_or_format, known_platform, license_ref, older_dotted, plain_id, plain_token, safe_path, semver};
use crate::signing::{self, Signature};
use crate::{is_sha256, refused, Result};
use std::collections::BTreeSet;

pub const MAX_MANIFEST: u64 = 16 << 20;
pub const MAX_SIGNATURE: u64 = 4096;
/// One part's listing, and all of a package's together: a read keeps every one in memory.
pub const MAX_LISTING: u64 = 64 << 20;
pub const MAX_PARTS: usize = 4096;
pub const MAX_PLUGINS: usize = 1024;
pub const MAX_BUILDS_PER_PART: usize = 64;
pub const MAX_ITEMS_PER_PART: usize = 65_536;
pub const MAX_DEPENDENCIES: usize = 256;
pub const MAX_INSTALLED: u64 = 256 << 30;
const DEPTH: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependency {
    pub id: String,
    pub version: String,
    /// The newest version it works with (`maxVersion`, x.y.z); empty for any newer.
    pub max_version: String,
    /// The repository it comes from, an https:// address; empty for the one installing.
    pub repository: String,
}

/// The Oscairn versions a package installs on (`requiresOscairn`), each x.y.z: `max` empty for any newer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OscairnRange {
    pub min: String,
    pub max: String,
}

impl OscairnRange {
    /// Why Oscairn `running` may not install it, or None.
    pub fn refusal(&self, running: &str) -> Option<String> {
        if older_dotted(running, &self.min) {
            return Some(format!("it requires Oscairn {} or newer; update Oscairn first", self.min));
        }
        if !self.max.is_empty() && older_dotted(&self.max, running) {
            return Some(format!("it was made for Oscairn up to {}; this Oscairn is {running}", self.max));
        }
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetNeed {
    pub id: String,
    /// The least version.
    pub version: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plugin {
    pub format: String,
    pub id: String,
    pub version: String,
    pub name: String,
    /// The publisher's claim (RFC 0043), empty for none.
    pub opens_state_from: String,
    pub sound_changes: String,
    pub assets: Vec<AssetNeed>,
    /// Its own UI (RFC 0048, `ui`): None for a plugin with only the generated editor.
    pub ui: Option<crate::ui::Ui>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Build {
    pub format: String,
    pub id: String,
    pub version: String,
    /// The bundle within the part: one `.clap` file or folder.
    pub path: String,
    /// Its digest, bundleDigest, as a Performance's lock records it.
    pub sha256: String,
    pub signatures: Vec<Signature>,
    /// Its declared estimate (RFC 0025): the busiest block's share of the block's time and the bytes it holds; 0 for none.
    pub cpu: f64,
    pub memory: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub kind: String,
    pub id: String,
    pub name: String,
    /// Its folder in the part: `<type folder>/<name>`.
    pub path: String,
    pub signatures: Vec<Signature>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Build,
    Assets,
    Library,
    Licenses,
    /// An app (RFC 0022, "Packaging"): one platform's build of it, the folder its app.json is in.
    App,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Build => "build",
            Kind::Assets => "assets",
            Kind::Library => "library",
            Kind::Licenses => "licenses",
            Kind::App => "app",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub kind: Kind,
    pub optional: bool,
    /// Its listing's SHA-256 and size: the part's identity.
    pub listing: String,
    pub listing_size: u64,
    /// The bytes its files take.
    pub installed: u64,
    /// A build or app part's platform; empty otherwise.
    pub platform: String,
    /// An assets, library or app part's ID, version and name; empty otherwise.
    pub id: String,
    pub version: String,
    pub name: String,
    /// A build, assets or library part's own license; empty for the manifest's.
    pub license: String,
    /// A build, assets or library part's own source (an https:// URL and a commit or tag); empty for the manifest's.
    pub source_url: String,
    pub source_revision: String,
    pub builds: Vec<Build>,
    pub items: Vec<Item>,
    /// An app part's digest (the part's files, as a bundle's) and its signatures (`oscairn-app-1`); empty otherwise.
    pub sha256: String,
    pub signatures: Vec<Signature>,
}

impl Part {
    /// Whether it holds exactly these builds (format, ID, version), in any order: none, for a part that is not a build.
    pub fn holds_builds(&self, builds: &[(String, String, String)]) -> bool {
        self.builds.len() == builds.len() && self.builds.iter().all(|b| builds.iter().any(|(f, i, v)| (f, i, v) == (&b.format, &b.id, &b.version)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelsFor {
    pub id: String,
    /// Optional least version of the plugin's package; empty for none.
    pub version: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    /// The package's own version (decided 2026-12-06: it moves independently of its plugins').
    pub release: String,
    pub license: String,
    pub source_url: String,
    pub source_revision: String,
    /// The Oscairn versions it installs on; None for any.
    pub requires_oscairn: Option<OscairnRange>,
    pub dependencies: Vec<Dependency>,
    /// Soft relation to the plugin package whose models this package carries (RFC 0052).
    pub models_for: Option<ModelsFor>,
    pub plugins: Vec<Plugin>,
    pub parts: Vec<Part>,
}

fn name_ok(name: &str) -> bool {
    name.chars().count() <= 128 && !name.chars().any(|c| is_hidden_or_format(c) || (c != ' ' && c.is_whitespace()))
}

impl Manifest {
    /// Reads `library.json`'s exact bytes and checks every manifest rule.
    pub fn parse(bytes: &[u8]) -> Result<Manifest> {
        if bytes.len() as u64 > MAX_MANIFEST {
            return Err(refused("the manifest is over 16 MiB"));
        }
        let v = crate::json::parse(bytes, DEPTH).map_err(|e| refused(format!("the manifest is not valid JSON: {e}")))?;
        let d = Obj::new(&v, "the manifest", &["format", "version", "id", "name", "release", "license", "source", "requiresOscairn", "dependencies", "modelsFor", "plugins", "parts"])?;
        // The format first, so that another format's manifest is named as such, not as a missing field.
        if d.get("format") != Some(&Value::String("oscairn.package".into())) {
            if d.get("format") == Some(&Value::String("oscairn.library".into())) {
                return Err(refused("an archive from an older Oscairn (version 3): export it again"));
            }
            return Err(refused("it is not an Oscairn package"));
        }
        if d.get("version") != Some(&Value::U64(4)) {
            return Err(refused("its version is not 4: a system update may read it"));
        }
        let mut m = Manifest {
            id: d.str("id")?.to_owned(),
            name: d.str("name")?.to_owned(),
            release: d.str("release")?.to_owned(),
            license: d.opt_str("license")?.unwrap_or_default().to_owned(),
            source_url: String::new(),
            source_revision: String::new(),
            requires_oscairn: None,
            dependencies: Vec::new(),
            models_for: None,
            plugins: Vec::new(),
            parts: Vec::new(),
        };
        if !plain_id(&m.id) || !plain_id(&m.release) || !name_ok(&m.name) {
            return Err(refused(
                "its ID, release or name is wrong (an ID and release are 1 to 64 letters, digits, `.`, `-` and `_`; a name at most 128 characters)",
            ));
        }
        if m.license.len() > 256 {
            return Err(refused("its license is too long"));
        }
        if let Some(source) = d.get("source").filter(|s| **s != Value::Null) {
            (m.source_url, m.source_revision) = source_of(source)?;
        }
        if let Some(r) = d.get("requiresOscairn") {
            let o = Obj::new(r, "requiresOscairn", &["min", "max"])?;
            let range = OscairnRange { min: o.str("min")?.to_owned(), max: o.opt_str("max")?.unwrap_or_default().to_owned() };
            if !semver(&range.min) || o.get("max").is_some() && !semver(&range.max) {
                return Err(refused("requiresOscairn's min and max are versions x.y.z"));
            }
            if !range.max.is_empty() && older_dotted(&range.max, &range.min) {
                return Err(refused("requiresOscairn's max is older than its min"));
            }
            m.requires_oscairn = Some(range);
        }
        if let Some(deps) = d.get("dependencies") {
            let deps = Obj::new(deps, "its dependencies", &["packages"])?;
            for e in deps.opt_array("packages")? {
                let o = Obj::new(e, "a package dependency", &["id", "version", "maxVersion", "repository"])?;
                let dep = Dependency {
                    id: o.str("id")?.to_owned(),
                    version: o.str("version")?.to_owned(),
                    max_version: o.opt_str("maxVersion")?.unwrap_or_default().to_owned(),
                    repository: o.opt_str("repository")?.unwrap_or_default().to_owned(),
                };
                // A bound above needs both ends comparable: x.y.z, the least not past the newest.
                if o.get("maxVersion").is_some() && (!semver(&dep.version) || !semver(&dep.max_version) || older_dotted(&dep.max_version, &dep.version)) {
                    return Err(refused(format!("a package dependency's version and maxVersion are not x.y.z, the least first: {}", dep.id)));
                }
                let repository_ok = dep.repository.is_empty()
                    || (dep.repository.starts_with("https://") && dep.repository.len() <= 2048 && !dep.repository.bytes().any(|c| c <= b' ' || c == 127));
                if !plain_id(&dep.id) || !plain_id(&dep.version) || !repository_ok || dep.id == m.id || m.dependencies.iter().any(|x| x.id == dep.id) {
                    return Err(refused(format!("a package dependency is wrong, named twice or the package itself: {}", dep.id)));
                }
                m.dependencies.push(dep);
                if m.dependencies.len() > MAX_DEPENDENCIES {
                    return Err(refused("it names more than 256 package dependencies"));
                }
            }
        }
        if let Some(mf) = d.get("modelsFor").filter(|v| **v != Value::Null) {
            m.models_for = Some(models_for_of(mf, &m.id)?);
        }
        let plugins = d.array("plugins")?;
        if plugins.len() > MAX_PLUGINS {
            return Err(refused("it lists more than 1,024 plugins"));
        }
        for e in plugins {
            m.plugins.push(plugin(e, &m.plugins)?);
        }
        let parts = d.array("parts")?;
        if parts.len() > MAX_PARTS {
            return Err(refused("it has more than 4,096 parts"));
        }
        if parts.is_empty() {
            return Err(refused("it has no parts"));
        }
        for e in parts {
            let p = part(e, &m.plugins)?;
            m.parts.push(p);
        }
        m.check_parts()?;
        Ok(m)
    }

    /// The rules across parts and plugins.
    fn check_parts(&self) -> Result<()> {
        let mut listings = BTreeSet::new();
        let mut ids = BTreeSet::new();
        let mut bundles = BTreeSet::new();
        let mut builds = BTreeSet::new();
        let mut apps = BTreeSet::new();
        let mut app_versions = std::collections::BTreeMap::new();
        let (mut installed, mut listed) = (0u64, 0u64);
        for p in &self.parts {
            if !listings.insert(&p.listing) {
                return Err(refused(format!("two parts with one listing: {}", p.listing)));
            }
            installed = installed.saturating_add(p.installed);
            listed = listed.saturating_add(p.listing_size);
            match p.kind {
                Kind::Assets | Kind::Library if !ids.insert((p.kind, &p.id)) => {
                    return Err(refused(format!("two {} parts with the ID {}", p.kind.name(), p.id)))
                }
                Kind::Licenses if !ids.insert((p.kind, &p.id)) => return Err(refused("two licenses parts")),
                Kind::Build => {
                    let path = p.builds.first().map(|b| b.path.as_str()).unwrap_or_default();
                    if !bundles.insert((&p.platform, path)) {
                        return Err(refused(format!("two {} build parts for {path}", p.platform)));
                    }
                    for b in &p.builds {
                        if !builds.insert((&b.format, &b.id, &b.version, &p.platform)) {
                            return Err(refused(format!("two {} builds of {} {}", p.platform, b.id, b.version)));
                        }
                    }
                }
                Kind::App => {
                    if !apps.insert((&p.id, &p.platform)) {
                        return Err(refused(format!("two {} parts of the app {}", p.platform, p.id)));
                    }
                    if *app_versions.entry(&p.id).or_insert(&p.version) != &p.version {
                        return Err(refused(format!("the app {} at two versions: one package holds one version of an app", p.id)));
                    }
                }
                _ => {}
            }
        }
        if installed > MAX_INSTALLED {
            return Err(refused("it takes more than 256 GiB installed"));
        }
        if listed > MAX_LISTING {
            return Err(refused("its parts' listings take more than 64 MiB together"));
        }
        for plugin in &self.plugins {
            if !builds.iter().any(|(f, i, v, _)| (*f, *i, *v) == (&plugin.format, &plugin.id, &plugin.version)) {
                return Err(refused(format!("a plugin with no build: {} {}", plugin.id, plugin.version)));
            }
            // A UI module only for a platform the plugin is built for (RFC 0048): it travels in that build's part.
            for platform in plugin.ui.iter().flat_map(|u| &u.modules).flat_map(|m| &m.platforms) {
                if !builds.contains(&(&plugin.format, &plugin.id, &plugin.version, platform)) {
                    return Err(refused(format!("the UI of {} has a module for {platform}, where the package has no build of it", plugin.id)));
                }
            }
        }
        // Licenses and source (their §6: object code goes with its source and its notices), per part: a build's license is its own, else the manifest's; a library names its own or none.
        let has_licenses = self.parts.iter().any(|p| p.kind == Kind::Licenses);
        let mut licensed: Vec<(&str, &str, &str)> = Vec::new(); // license, what, source
        for p in &self.parts {
            let code = matches!(p.kind, Kind::Build | Kind::App);
            let license = if code && p.license.is_empty() { self.license.as_str() } else { p.license.as_str() };
            let source = if p.source_url.is_empty() { self.source_url.as_str() } else { p.source_url.as_str() };
            match p.kind {
                Kind::Build => {
                    if license.is_empty() {
                        return Err(refused("a package of plugin builds names no license"));
                    }
                    licensed.push((license, "its plugin builds", source));
                }
                Kind::App => {
                    if license.is_empty() {
                        return Err(refused(format!("the app {} names no license, nor does its package", p.id)));
                    }
                    licensed.push((license, p.id.as_str(), source));
                }
                Kind::Assets | Kind::Library if !license.is_empty() => licensed.push((license, p.id.as_str(), source)),
                _ => {}
            }
        }
        for (license, what, source) in licensed {
            if copyleft(license) && (source.is_empty() || !has_licenses) {
                return Err(refused(format!(
                    "{what}, under {license}, come without their source (an https:// address and a commit or tag) or a licenses part"
                )));
            }
            if license_ref(license) && !has_licenses {
                return Err(refused(format!("{what}, under {license}, come without a licenses part holding its text")));
            }
        }
        Ok(())
    }

    /// The plugin entry a build names.
    pub fn plugin(&self, b: &Build) -> Option<&Plugin> {
        self.plugins.iter().find(|p| (&p.format, &p.id, &p.version) == (&b.format, &b.id, &b.version))
    }
}

fn plugin(e: &Value, before: &[Plugin]) -> Result<Plugin> {
    let o = Obj::new(e, "a plugin", &["format", "id", "version", "name", "opensStateFrom", "soundChanges", "assets", "ui"])?;
    let mut p = Plugin {
        format: o.str("format")?.to_owned(),
        id: o.str("id")?.to_owned(),
        version: o.str("version")?.to_owned(),
        name: o.str("name")?.to_owned(),
        opens_state_from: o.opt_str("opensStateFrom")?.unwrap_or_default().to_owned(),
        sound_changes: o.opt_str("soundChanges")?.unwrap_or_default().to_owned(),
        assets: Vec::new(),
        ui: None,
    };
    if p.format == "lv2" {
        return Err(refused(format!("an LV2 plugin, which would run inside the engine and not in a sandbox; install it on the device by hand: {}", p.id)));
    }
    if p.format != "clap" || !plain_token(&p.id) || p.id.len() > 256 || !plain_token(&p.version) || p.version.len() > 128 {
        return Err(refused("a plugin's format, ID or version is wrong (an ID or version is empty or holds whitespace or a control character)"));
    }
    if !name_ok(&p.name) {
        return Err(refused(format!("a plugin's name is wrong: {}", p.id)));
    }
    if before.iter().any(|q| (&q.format, &q.id, &q.version) == (&p.format, &p.id, &p.version)) {
        return Err(refused(format!("a plugin listed twice: {}", p.id)));
    }
    // The publisher's claim (RFC 0043): versions that are dotted numbers, the oldest not newer than this one.
    let (from, changes) = (o.get("opensStateFrom").is_some(), o.get("soundChanges").is_some());
    if from || changes {
        if !from {
            return Err(refused(format!("a plugin says soundChanges without opensStateFrom: {}", p.id)));
        }
        if !dotted_version(&p.version) || !dotted_version(&p.opens_state_from) {
            return Err(refused(format!("a plugin's opensStateFrom needs versions that are dotted numbers (at most four parts): {}", p.id)));
        }
        if older_dotted(&p.version, &p.opens_state_from) {
            return Err(refused(format!("a plugin's opensStateFrom is newer than its version: {}", p.id)));
        }
        if p.sound_changes.len() > 1000 || (changes && p.sound_changes.is_empty()) {
            return Err(refused(format!("a plugin's soundChanges is empty or over 1,000 bytes: {}", p.id)));
        }
    }
    let assets = o.opt_array("assets")?;
    if assets.len() > 256 {
        return Err(refused(format!("a plugin needs more than 256 asset libraries: {}", p.id)));
    }
    for a in assets {
        let a = Obj::new(a, "a plugin's asset library", &["id", "version"])?;
        let need = AssetNeed { id: a.str("id")?.to_owned(), version: a.str("version")?.to_owned() };
        if !plain_id(&need.id) || !plain_id(&need.version) || p.assets.iter().any(|x| x.id == need.id) {
            return Err(refused(format!("a plugin's asset library is wrong or named twice: {}", need.id)));
        }
        p.assets.push(need);
    }
    p.ui = o.get("ui").map(|u| crate::ui::parse(u, &p.id)).transpose()?;
    Ok(p)
}

fn part(e: &Value, plugins: &[Plugin]) -> Result<Part> {
    // The kind first: an unknown kind refuses the whole package (decided 2026-12-06), named.
    let kind = match e.get("kind").and_then(Value::as_str) {
        Some("build") => Kind::Build,
        Some("assets") => Kind::Assets,
        Some("library") => Kind::Library,
        Some("licenses") => Kind::Licenses,
        Some("app") => Kind::App,
        Some(other) => return Err(refused(format!("a part of a kind this Oscairn cannot read: {other} (a system update may read it)"))),
        None => return Err(refused("a part without its kind")),
    };
    let common = ["kind", "role", "listing", "installed"];
    let own: &[&str] = match kind {
        Kind::Build => &["platform", "builds", "license", "source"],
        Kind::Assets => &["id", "version", "name", "license", "source"],
        Kind::Library => &["id", "version", "name", "items", "license", "source"],
        Kind::Licenses => &[],
        Kind::App => &["platform", "id", "version", "name", "sha256", "signatures", "license", "source"],
    };
    let allowed: Vec<&str> = common.iter().chain(own).copied().collect();
    let o = Obj::new(e, "a part", &allowed)?;
    let optional = match o.str("role")? {
        "required" => false,
        "optional" if kind == Kind::Library => true,
        _ => return Err(refused(format!("a {} part's role is not required, or optional for a library", kind.name()))),
    };
    let listing = Obj::new(o.get("listing").unwrap_or(&Value::Null), "a part's listing", &["sha256", "size"])?;
    let mut p = Part {
        kind,
        optional,
        listing: listing.str("sha256")?.to_owned(),
        listing_size: listing.u64("size")?,
        installed: o.u64("installed")?,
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
    };
    if !is_sha256(&p.listing) || p.listing_size == 0 || p.listing_size > MAX_LISTING || p.installed > MAX_INSTALLED {
        return Err(refused("a part's listing is not a SHA-256 and a size of at most 64 MiB, or it takes more than 256 GiB"));
    }
    if kind != Kind::Licenses {
        if let Some(v) = o.get("source").filter(|s| **s != Value::Null) {
            (p.source_url, p.source_revision) = source_of(v)?;
        }
    }
    if matches!(kind, Kind::Build | Kind::Library | Kind::App) {
        p.license = o.opt_str("license")?.unwrap_or_default().to_owned();
        if p.license.len() > 256 {
            return Err(refused(format!("a {} part's license is too long", kind.name())));
        }
    }
    match kind {
        Kind::Build => {
            p.platform = o.str("platform")?.to_owned();
            if !known_platform(&p.platform) {
                return Err(refused(format!("a build part for no known platform: {}", p.platform)));
            }
            let builds = o.array("builds")?;
            if builds.is_empty() || builds.len() > MAX_BUILDS_PER_PART {
                return Err(refused("a build part with no builds or more than 64"));
            }
            for b in builds {
                p.builds.push(build(b, &p.platform, plugins)?);
            }
            let path = &p.builds.first().map(|b| b.path.clone()).unwrap_or_default();
            if p.builds.iter().any(|b| &b.path != path) {
                return Err(refused("a build part holds builds at two paths: one bundle is one part"));
            }
        }
        Kind::Assets | Kind::Library => {
            (p.id, p.version, p.name) = (o.str("id")?.to_owned(), o.str("version")?.to_owned(), o.str("name")?.to_owned());
            if !plain_id(&p.id) || !plain_id(&p.version) || !name_ok(&p.name) {
                return Err(refused(format!("a {} part's ID, version or name is wrong: {}", kind.name(), p.id)));
            }
            if kind == Kind::Assets {
                if p.id.eq_ignore_ascii_case("user") {
                    return Err(refused("an assets part takes the ID of the user's own sample library"));
                }
                p.license = o.str("license")?.to_owned();
                if p.license.is_empty() || p.license.len() > 256 {
                    return Err(refused(format!("an assets part names no license, or one too long: {}", p.id)));
                }
            } else {
                let items = o.array("items")?;
                if items.len() > MAX_ITEMS_PER_PART {
                    return Err(refused("a library part lists more than 65,536 items"));
                }
                let mut ids = BTreeSet::new();
                for i in items {
                    let item = item(i)?;
                    if !ids.insert(item.id.clone()) {
                        return Err(refused(format!("an item twice in the library {}: {}", p.id, item.id)));
                    }
                    p.items.push(item);
                }
            }
        }
        Kind::App => {
            (p.platform, p.id, p.version, p.name) = (o.str("platform")?.to_owned(), o.str("id")?.to_owned(), o.str("version")?.to_owned(), o.str("name")?.to_owned());
            (p.sha256, p.signatures) = (o.str("sha256")?.to_owned(), signing::signatures(o.get("signatures"))?);
            if !known_platform(&p.platform) {
                return Err(refused(format!("an app part for no known platform: {}", p.platform)));
            }
            if !plain_id(&p.id) || !plain_id(&p.version) || p.name.trim().is_empty() || !name_ok(&p.name) || !is_sha256(&p.sha256) {
                return Err(refused(format!("an app part's ID, version, name or digest is wrong: {}", p.id)));
            }
            // Each signature over the app's ID, version, platform and digest (RFC 0006, "App signature"), checked here as a build's is.
            let message = signing::app_message(&p.id, &p.version, &p.platform, &p.sha256);
            if p.signatures.iter().any(|s| !signing::verify(s, &message)) {
                return Err(refused(format!("an app's signature does not verify: {} {} {}", p.platform, p.id, p.version)));
            }
            // Oscairn's own apps' IDs (`oscairn`, `oscairn.*`, `org.oscairn.*`), in any case (a volume that ignores case
            // gives them one data folder), are the official key's alone: another app under one would take that app's data
            // and the musician's choices for it.
            let own = p.id.to_ascii_lowercase();
            if (own == "oscairn" || own.starts_with("oscairn.") || own.starts_with("org.oscairn.")) && !p.signatures.iter().any(|s| s.key == signing::OFFICIAL_KEY) {
                return Err(refused(format!("the app ID {} is Oscairn's own, signed by its key alone", p.id)));
            }
        }
        Kind::Licenses => {}
    }
    Ok(p)
}

/// Soft relation to the plugin package whose models this package carries (RFC 0052):
/// either a package ID string or `{"id": "<package ID>", "version": "<optional least version>"}`.
fn models_for_of(v: &Value, self_id: &str) -> Result<ModelsFor> {
    let (id, version, has_version) = match v {
        Value::String(s) => (s.clone(), String::new(), false),
        Value::Object(_) => {
            let o = Obj::new(v, "modelsFor", &["id", "version"])?;
            let id = o.str("id")?.to_owned();
            let has_version = o.get("version").is_some();
            let version = o.opt_str("version")?.unwrap_or_default().to_owned();
            (id, version, has_version)
        }
        _ => return Err(refused("modelsFor is not a package ID or {id, version}")),
    };
    if !plain_id(&id) || id == self_id {
        return Err(refused(format!("modelsFor package ID is wrong or the package itself: {id}")));
    }
    if has_version && !plain_id(&version) {
        return Err(refused(format!("modelsFor version is wrong: {version}")));
    }
    Ok(ModelsFor { id, version })
}

/// A source as the manifest and its parts state it: an https:// address and a commit or tag.
fn source_of(v: &Value) -> Result<(String, String)> {
    let s = Obj::new(v, "its source", &["url", "revision"])?;
    let (url, revision) = (s.str("url")?.to_owned(), s.str("revision")?.to_owned());
    let plain = |s: &str| !s.bytes().any(|c| c <= b' ' || c == 127);
    if !url.starts_with("https://") || url.len() > 2048 || !plain(&url) || revision.is_empty() || revision.len() > 128 || !plain(&revision) {
        return Err(refused("its source is not an https:// address and a commit or tag"));
    }
    Ok((url, revision))
}

fn build(e: &Value, platform: &str, plugins: &[Plugin]) -> Result<Build> {
    let o = Obj::new(e, "a build", &["format", "id", "version", "path", "sha256", "signatures", "estimate"])?;
    let mut b = Build {
        format: o.str("format")?.to_owned(),
        id: o.str("id")?.to_owned(),
        version: o.str("version")?.to_owned(),
        path: o.str("path")?.to_owned(),
        sha256: o.str("sha256")?.to_owned(),
        signatures: signing::signatures(o.get("signatures"))?,
        cpu: 0.0,
        memory: 0,
    };
    if !plugins.iter().any(|p| (&p.format, &p.id, &p.version) == (&b.format, &b.id, &b.version)) {
        return Err(refused(format!("a build of a plugin the manifest does not list: {} {}", b.id, b.version)));
    }
    // The store installs the bundle by its name and finds it by its extension.
    if !safe_path(&b.path) || b.path.contains('/') || !b.path.ends_with(".clap") || b.path.len() == ".clap".len() {
        return Err(refused(format!("a build is not one .clap bundle at the part's root: {}", b.path)));
    }
    if !is_sha256(&b.sha256) {
        return Err(refused(format!("a build's digest is not a SHA-256: {}", b.path)));
    }
    if let Some(estimate) = o.get("estimate") {
        let e = Obj::new(estimate, "a build's estimate", &["cpu", "memory"])?;
        let number = |k| e.get(k).and_then(Value::as_f64).ok_or_else(|| refused(format!("a build's estimate needs its cpu and memory: {}", b.path)));
        let (cpu, memory) = (number("cpu")?, number("memory")?);
        if !(0.0..=64.0).contains(&cpu) || !(0.0..=(1u64 << 40) as f64).contains(&memory) {
            return Err(refused(format!("a build's estimate is out of range: {}", b.path)));
        }
        (b.cpu, b.memory) = (cpu, memory as u64);
    }
    // Each signature over this build's format, ID, version, platform and digest, checked here: the
    // manifest carries every platform's, so trust is judged without fetching other platforms' parts.
    let message = signing::build_message(&b.format, &b.id, &b.version, platform, &b.sha256);
    if b.signatures.iter().any(|s| !signing::verify(s, &message)) {
        return Err(refused(format!("a build's signature does not verify: {platform} {} {}", b.id, b.version)));
    }
    Ok(b)
}

fn item(e: &Value) -> Result<Item> {
    let o = Obj::new(e, "an item", &["kind", "id", "name", "path", "signatures"])?;
    let item = Item {
        kind: o.str("kind")?.to_owned(),
        id: o.str("id")?.to_owned(),
        name: o.str("name")?.to_owned(),
        path: o.str("path")?.to_owned(),
        signatures: signing::signatures(o.get("signatures"))?,
    };
    // Built-ins live at `<Performances|Sounds|Setlists>/<name>`; all other item types live at `Items/<kind>/<name>`.
    let path_ok = match item.kind.as_str() {
        "performance" | "sound" | "setlist" => item.path.split('/').count() == 2,
        _ => {
            item.path.split('/').count() == 3
                && item.path.strip_prefix("Items/").and_then(|rest| rest.split_once('/')).is_some_and(|(kind, _)| kind == item.kind)
        }
    };
    if !plain_id(&item.kind) || !plain_id(&item.id) || !safe_path(&item.path) || !path_ok {
        return Err(refused(format!("an item's kind, ID or path is wrong: {}", item.path)));
    }
    if !name_ok(&item.name) {
        return Err(refused(format!("an item's name is wrong: {}", item.id)));
    }
    Ok(item)
}

/// `library.sig`: at most 4 KiB, one signature over the manifest's exact bytes.
pub fn read_signature(sig: &[u8], manifest: &[u8]) -> Result<Signature> {
    read_signature_over(sig, &signing::archive_message(manifest))
}

pub(crate) fn read_signature_over(sig: &[u8], message: &[u8]) -> Result<Signature> {
    if sig.len() as u64 > MAX_SIGNATURE {
        return Err(refused("its signature is over 4 KiB"));
    }
    let v = crate::json::parse(sig, 2).map_err(|_| refused("its signature is not valid JSON"))?;
    let s = signing::signature_from(&v)?;
    if !signing::verify(&s, message) {
        return Err(refused("its signature does not verify"));
    }
    Ok(s)
}
