// SPDX-License-Identifier: AGPL-3.0-or-later
//! Widgets a plugin ships as `.slint` files (RFC 0051), compiled at run time by slint-interpreter and drawn inside the
//! shell's own compiled tree, through Slint's experimental ComponentContainer (slint/widgets/on/slot.slint) fed by a
//! ComponentFactory whose instances the interpreter makes with `create_embedded` (step 1, #621).
//!
//! The runtime (step 4, #624): the contract of widget API version 1 (`@oscairn/widget-1.slint`; in: values, texts,
//! steps, waiting, data, focused, the size; out: set, begin, end, select; adjust and activate for stops), the host's
//! own file loader (the widget's folder and the library only), the cache of compiled definitions, the limits (the
//! owner's, 2026-12-15) and the fallback. A widget is compiled when the shell is idle, never when its page opens: the
//! page draws the fallback until it is ready. The parameter page (src/params.rs) makes each focus stop a tile, so the
//! cursor, the dial, the screen knobs and the accessible nodes are the grid's own.
//!
//! The probe (built only with the `widget-probe` feature, never in a product) runs when OSCAIRN_WIDGET_PROBE names a
//! set, or a file `widget-probe` in the config folder holds one (a device's start script passes no environment of its
//! own): `all` measures, in order, the memory, the compile
//! times, 32 cached definitions, the draws (bursts the KMS backend's frame statistics report, SLINT_KMS_FRAME_STATS,
//! which the probe turns on) and the repeaters. Every line it writes starts with "widget-probe:".

use crate::plugin_layout::Stop;
use crate::Shell;
#[cfg(any(test, feature = "widget-probe"))]
use crate::WidgetProbe;
use slint::{ComponentFactory, ComponentHandle, Model, ModelRc, VecModel};
use slint_interpreter::{Compiler, ComponentDefinition, ComponentInstance, DiagnosticLevel, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

mod texts;

/// `@oscairn/widget-1.slint`, served from memory: the contract's names with fixed tokens.
const LIBRARY: &str = include_str!("../slint/widgets/widget-1.slint");
/// `@oscairn/controls-1.slint`, served from memory: reusable host-provided UI primitives (RFC 0051, #983).
const CONTROLS_LIBRARY: &str = include_str!("../slint/widgets/controls-1.slint");
const LIBRARY_DIR: &str = "/oscairn-library";
const VOCABULARY_DIR: &str = "/oscairn-vocabulary";
/// The sample widget: RFC 0051's ADSR sketch (a path, four handles, a text).
#[cfg(any(test, feature = "widget-probe"))]
pub const ADSR: &str = include_str!("../tests/fixtures/widgets/adsr.slint");

/// Runs a future that never waits (the loader below answers at once) to its end.
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(v) = future.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

/// The contract's inputs (API 1): what the host sets on a widget that declares them, in this order the models of
/// `Contract`, then `focused` and `selected`. The widgets guide's tables (docs/layout-widgets.md) are checked against these.
pub const INPUTS: [&str; 8] = ["values", "texts", "steps", "waiting", "data", "names", "focused", "selected"];
/// The callbacks a widget calls, which the host acts on.
pub const OUTPUTS: [&str; 5] = ["set", "begin", "end", "select", "choose"];
/// The callbacks the host calls on a widget that declares them: a knob on an `adjust` stop, a press on a stop.
pub const CALLED: [&str; 2] = ["adjust", "activate"];
/// The widget API versions this host draws; a widget written for another shows its fallback.
pub const API: std::ops::RangeInclusive<u32> = 1..=1;
/// The largest widget file, and any file it imports (the owner, 2026-12-15: a 64 KiB widget took 0.73 s to compile on
/// the FANTOM).
pub const MOST_BYTES: u64 = 16 * 1024;
/// The slowest frame a widget may take at the size it is drawn (Part Edit's pane): the 30-a-second cap.
pub const MOST_FRAME: Duration = Duration::from_millis(33);
/// The most elements a widget's instance may have, repeated ones counted (about 2.6 KiB each).
pub const MOST_ELEMENTS: usize = 1_000;
/// Compiled definitions kept (about 1.3 MB each on the FANTOM), and so the most widgets a page draws.
pub const CACHED: usize = 8;
/// The most focus stops a widget lists (64: the bound parameters went to 128 for FM's envelopes, #716, the stops did not).
pub const MOST_STOPS: usize = 64;
/// The largest image file a widget may draw (RFC 0051: 2 MiB of images a plugin).
pub const MOST_IMAGE: u64 = 2 * 1024 * 1024;
/// The most pixels an image may decode to (a 2048 by 2048 picture: 16 MiB as RGBA), read from its header first.
pub const MOST_PIXELS: u64 = 2048 * 2048;
/// The longest text a widget may build, in bytes: a text joined to itself doubles without a loop (src/widgets/texts.rs).
pub const MOST_TEXT: usize = 64 * 1024;
/// The longest value text a widget is given, in bytes: a plugin's longer one is cut.
pub const MOST_VALUE_TEXT: usize = 256;
/// The widest or tallest a widget is drawn alone, in physical pixels (a hostile layout's place or a window's size cannot
/// make its buffer larger), and the most pixels that buffer holds (32 MiB as RGB565).
pub const MOST_SIDE: u32 = 8192;
pub const MOST_AREA: u64 = 4096 * 4096;
/// How often the idle queue compiles its next widget.
const IDLE: Duration = Duration::from_millis(100);
/// How often the drawn widgets are watched: one whose inputs changed has its elements counted and a frame timed (one
/// widget a tick, in turn, so the watch costs at most one widget's frame each `WATCH`).
const WATCH: Duration = Duration::from_millis(250);
/// A widget whose inputs have not changed for this long lets its shadow go (its memory), and makes one again on the
/// next change.
const QUIET: Duration = Duration::from_secs(2);
/// The value text the trial gives each parameter: as long as a plugin's might be.
const TRIAL_TEXT: &str = "-123.456 dB (a long value text, as a plugin may write one) ...";

/// Runs widget code (the interpreter's compile, an instance's properties, its callbacks): a panic in it is the
/// widget's fault, which shows its fallback. A build that aborts on a panic cannot catch one, so it runs no widget.
fn guard<T>(at: &str, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    if cfg!(panic = "abort") {
        return Err("this build cannot contain a widget's fault (it aborts on a panic)".into());
    }
    #[cfg(test)]
    if FAULT.with(|x| x.get()) == Some(at) {
        return std::panic::catch_unwind(|| -> Result<T, String> { panic!("a fault planted in {at}") }).unwrap_or_else(|_| Err(format!("the widget failed in {at}")));
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|_| Err(format!("the widget failed in {at}")))
}

#[cfg(test)]
thread_local! {
    /// Where the tests plant a panic (`guard`'s `at`).
    pub static FAULT: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
    /// Per-thread frame-time cap for `Alone::checked_frame` in tests that measure pixel area on slow debug runners.
    pub static FRAME_CAP: std::cell::Cell<Duration> = const { std::cell::Cell::new(MOST_FRAME) };
}

/// Reads a file the loader may serve: at most `MOST_BYTES`.
fn read_limited(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut text = String::new();
    std::fs::File::open(path)?.take(MOST_BYTES + 1).read_to_string(&mut text)?;
    if text.len() as u64 > MOST_BYTES {
        return Err(std::io::Error::other(format!("larger than {MOST_BYTES} bytes")));
    }
    Ok(text)
}

/// `path` as a regular file in `folder` (canonical): no symbolic link out of it, no device or pipe.
fn confined(folder: &Path, path: &Path) -> std::io::Result<PathBuf> {
    let refused = || std::io::Error::new(std::io::ErrorKind::PermissionDenied, "outside the widget's folder");
    if path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err(refused());
    }
    let p = path.canonicalize()?;
    if !p.starts_with(folder) || !std::fs::metadata(&p)?.is_file() {
        return Err(refused());
    }
    Ok(p)
}

/// A file of the widget's folder the loader served: the path the compiler knows it by, its name in the folder, its text.
struct Served {
    path: PathBuf,
    name: String,
    text: String,
}

/// Where `at` is written, `<file>:<line>: ` as the compiler's own diagnostics say it, when that is in a file of the
/// widget's (not the host's library or Slint's).
fn place(at: &dyn i_slint_compiler::diagnostics::Spanned, served: &[Served]) -> Option<String> {
    let file = at.source_file()?;
    let name = &served.iter().find(|s| s.path == file.path())?.name;
    let span = at.span();
    span.is_valid().then(|| format!("{name}:{}: ", file.line_column(span.offset, i_slint_compiler::diagnostics::ByteFormat::Utf8).0))
}

/// Where an element is written, or the component of the widget's it came with.
fn element_place(e: &i_slint_compiler::object_tree::ElementRc, served: &[Served]) -> Option<String> {
    e.borrow().debug.iter().find_map(|d| d.node.QualifiedName().and_then(|n| place(&*n, served)).or_else(|| place(&*d.node, served)))
}

/// What `find` picks of the syntax of the widget's files, each with its place.
fn written(served: &[Served], find: impl Fn(&i_slint_compiler::parser::SyntaxNode, &i_slint_compiler::parser::SyntaxNode) -> Option<String>) -> Vec<(String, String)> {
    let mut all = vec![];
    for file in served {
        let root = i_slint_compiler::parser::parse(file.text.clone(), Some(&file.path), &mut Default::default());
        all.extend(root.descendants().filter_map(|n| Some((place(&n, served)?, find(&root, &n)?))));
    }
    all
}

/// The colors written in the widget's files, which follow no theme (RFC 0051, Theming), each with its place: `#rrggbb`,
/// `red`, `Colors.red`. Not a fully transparent one, nor a name the file declares as its own.
fn fixed_colors(served: &[Served]) -> Vec<(String, String)> {
    use i_slint_compiler::parser::SyntaxKind;
    written(served, |root, n| {
        if n.kind() != SyntaxKind::Expression {
            return None;
        }
        if let Some(t) = n.child_token(SyntaxKind::ColorLiteral) {
            let t = t.text().to_string();
            let clear = (t.len() == 5 && t.ends_with('0')) || (t.len() == 9 && t.ends_with("00"));
            return (!clear).then_some(t);
        }
        let name = n.child_node(SyntaxKind::QualifiedName)?.text().to_string().trim().to_string();
        let color = name.strip_prefix("Colors.").unwrap_or(&name);
        let own = || root.descendants().any(|d| d.kind() == SyntaxKind::DeclaredIdentifier && d.text().to_string().trim() == name);
        (color != "transparent" && i_slint_compiler::lookup::named_colors().contains_key(color) && !own()).then_some(name)
    })
}

/// A compiler whose imports reach only the host's library and, when given, the widget's own folder (canonical): the
/// default loader reads any path (RFC 0051, Security). Slint's compiler takes defaults from the environment, which in a
/// DAW is the DAW's: each is set here, so a widget compiles alike in every process. `SLINT_EMBED_RESOURCES` would have the
/// compiler read images itself, from any folder, and hide them from `audit`. `served` gets each file it reads of the folder.
fn compiler(folder: Option<PathBuf>, served: Rc<RefCell<Vec<Served>>>) -> Compiler {
    let mut compiler = Compiler::default();
    let config = compiler.compiler_configuration(i_slint_core::InternalToken);
    config.embed_resources = i_slint_compiler::EmbedResourcesKind::Nothing;
    config.style = Some("fluent".into());
    config.const_scale_factor = None;
    config.enable_experimental = false;
    config.inline_all_elements = false;
    compiler.set_library_paths(HashMap::from([("oscairn".to_string(), PathBuf::from(LIBRARY_DIR))]));
    compiler.set_file_loader(move |path| {
        let found = if path == Path::new(LIBRARY_DIR).join("widget-1.slint") {
            Ok(LIBRARY.to_string())
        } else if path == Path::new(LIBRARY_DIR).join("controls-1.slint") {
            Ok(CONTROLS_LIBRARY.to_string())
        } else if path.starts_with(VOCABULARY_DIR) {
            match path.file_stem().and_then(|s| s.to_str()).and_then(vocabulary_source) {
                Some(src) => Ok(src.to_string()),
                None => Err(std::io::Error::new(std::io::ErrorKind::NotFound, "unknown vocabulary widget")),
            }
        } else {
            match &folder {
                Some(folder) => confined(folder, path).and_then(|p| {
                    let text = read_limited(&p)?;
                    let name = p.strip_prefix(folder).unwrap_or(&p).to_string_lossy().replace('\\', "/");
                    served.borrow_mut().push(Served { path: path.to_path_buf(), name, text: text.clone() });
                    Ok(text)
                }),
                None => Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "outside the widget's folder")),
            }
        };
        Box::pin(std::future::ready(Some(found)))
    });
    compiler
}

fn definition(result: slint_interpreter::CompilationResult, name: Option<&str>) -> Result<ComponentDefinition, String> {
    let errors: Vec<String> = result.diagnostics().filter(|d| d.level() == DiagnosticLevel::Error).map(|d| d.to_string()).collect();
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    match name {
        Some(name) => result.component(name).ok_or_else(|| format!("no exported component {name}")),
        None => result.components().next().ok_or_else(|| "no exported component".into()),
    }
}

/// Compiles a widget's source (the step 1 probe's way: its first component, no Theme of the host's).
#[cfg(any(test, feature = "widget-probe"))]
pub fn compile(source: &str, folder: Option<PathBuf>) -> Result<ComponentDefinition, String> {
    definition(block_on(compiler(folder, Default::default()).build_from_source(source.to_string(), PathBuf::from("widget.slint"))), None)
}

/// Compiles `component` of the widget file `file` in `folder`: through a host file of its own that exports the
/// component and the library's `Theme`, so the host can keep each instance's `Theme` current (an instance's globals
/// are its own, and only an exported global can be set). Then checks what it compiled to (`audit`), assuming up to
/// `WIDGET_PARAMS` bound parameters when checked standalone.
#[cfg(test)]
pub fn compile_widget(folder: &Path, file: &str, component: &str) -> Result<ComponentDefinition, String> {
    compile_widget_for(folder, file, component, oscairn_layout::WIDGET_PARAMS).map(|(d, _)| d)
}

/// Compiles and audits `component` of `file` in `folder` for a widget binding `params` parameters. Its definition, and
/// the files of the folder it is made of. Vocabulary widgets (`folder` = `VOCABULARY_DIR`) are served from memory.
fn compile_widget_for(folder: &Path, file: &str, component: &str, params: usize) -> Result<(ComponentDefinition, Vec<Served>), String> {
    let vocabulary = folder == Path::new(VOCABULARY_DIR);
    let folder = if vocabulary {
        PathBuf::from(VOCABULARY_DIR)
    } else {
        folder.canonicalize().map_err(|e| format!("the widget's folder: {e}"))?
    };
    let quoted = |s: &str| s.chars().all(|c| c.is_alphanumeric() || "-_./".contains(c));
    if !quoted(file) || !component.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_') {
        return Err("a widget's file or component name has characters it may not".into());
    }
    if !vocabulary && (Path::new(file).is_absolute() || Path::new(file).components().any(|c| !matches!(c, std::path::Component::Normal(_)))) {
        return Err("a widget's file is not a path in its folder".into());
    }
    let compiler_folder = if vocabulary { None } else { Some(folder.clone()) };
    let host = format!("export {{ Theme }} from \"@oscairn/widget-1.slint\";\nexport {{ {component} }} from \"{file}\";\n");
    let local = |e: String| e.replace(&format!("{}{}", folder.display(), std::path::MAIN_SEPARATOR), "");
    guard("compile", || {
        let served = Rc::new(RefCell::new(vec![]));
        let result = block_on(compiler(compiler_folder.clone(), served.clone()).build_from_source(host, folder.join("oscairn-widget-host.slint")));
        let d = definition(result, Some(component))?;
        let served = served.take();
        audit(&d, &folder, &served, params)?;
        Ok((d, served))
    })
    .map_err(local)
}

/// What a widget may be made of (RFC 0051, Security, the allow list): as a widget writes it, and the items the compiler
/// makes of it. Anything else is refused, wherever it comes from (the widget's own files, Slint's std-widgets), checked
/// on what it compiled to (every element, those a condition or an empty repeater would leave out too) and on its
/// instance's items. The widgets guide (docs/layout-widgets.md) lists the same; a test holds them together.
pub const ALLOWED_ELEMENTS: [(&str, &[&str]); 10] = [
    ("Rectangle", &["Rectangle", "BasicBorderRectangle", "BorderRectangle"]),
    ("Image", &["ImageItem", "ClippedImage"]),
    ("Text", &["SimpleText", "ComplexText"]),
    ("Path", &["Path"]),
    ("TouchArea", &["TouchArea"]),
    ("the layouts (HorizontalLayout, VerticalLayout, GridLayout) and elements of the widget's own", &["Empty"]),
    ("the clip property", &["Clip"]),
    ("the opacity property", &["Opacity"]),
    ("the drop-shadow properties", &["BoxShadow"]),
    ("the transform properties (rotation, scale)", &["Transform"]),
];

/// The built-in functions a widget may call (the compiler's names): math, colors, strings, reading arrays, the sizes and
/// layouts the compiler asks for itself. Not: timers, popups, focus, fonts, URLs, the clock, `debug`, `animation-tick`,
/// growing an array.
pub const ALLOWED_CALLS: [&str; 53] = [
    "GetWindowScaleFactor", "GetWindowDefaultFontSize", "DefaultWindowTitle", "ImplicitLayoutInfo", "ItemFontMetrics", "ImageSize", "Mod", "Round", "Ceil",
    "Floor", "Abs", "Sqrt", "Cos", "Sin", "Tan", "ACos", "ASin", "ATan", "ATan2", "Log", "Ln", "Pow", "Exp", "ToFixed", "ToPrecision",
    "ToStringUnlocalized", "StringToFloat", "StringIsFloat", "StringIsEmpty", "StringCharacterCount", "StringToLowercase",
    "StringToUppercase", "StringStartsWith", "StringEndsWith", "StringReplaceAll", "ColorRgbaStruct", "ColorHsvaStruct",
    "ColorOklchStruct", "ColorBrighter", "ColorDarker", "ColorTransparentize", "ColorMix", "ColorWithAlpha", "Rgb", "Hsv", "Oklch",
    "ArrayLength", "ArrayAny", "ArrayAll", "ArrayFindIndex", "Translate", "PathPointAt", "PathAngleAt",
];

/// The item types `ALLOWED_ELEMENTS` names, for the instance: `root` is the widget's own window, the one window allowed.
fn allowed_item(item: &i_slint_core::item_tree::ItemRc, root: bool) -> bool {
    use i_slint_core::items::*;
    (root && item.downcast::<WindowItem>().is_some())
        || item.downcast::<Empty>().is_some()
        || item.downcast::<Rectangle>().is_some()
        || item.downcast::<BasicBorderRectangle>().is_some()
        || item.downcast::<BorderRectangle>().is_some()
        || item.downcast::<ImageItem>().is_some()
        || item.downcast::<ClippedImage>().is_some()
        || item.downcast::<SimpleText>().is_some()
        || item.downcast::<ComplexText>().is_some()
        || item.downcast::<i_slint_core::items::Path>().is_some()
        || item.downcast::<TouchArea>().is_some()
        || item.downcast::<Clip>().is_some()
        || item.downcast::<Opacity>().is_some()
        || item.downcast::<BoxShadow>().is_some()
        || item.downcast::<Transform>().is_some()
}

/// An item of the instance that the allow list does not name, if any (its items made as the walk goes, at most
/// `MOST_ELEMENTS + 1`).
fn foreign_item(root: i_slint_core::item_tree::ItemRc) -> bool {
    let mut stack: Vec<_> = root.first_child().into_iter().collect();
    if !allowed_item(&root, true) {
        return true;
    }
    let mut n = 1;
    while let Some(item) = stack.pop() {
        n += 1;
        if n > MOST_ELEMENTS + 1 {
            break;
        }
        if !allowed_item(&item, false) {
            return true;
        }
        stack.extend(item.first_child());
        stack.extend(item.next_sibling());
    }
    false
}

/// What a widget compiled to, checked before it is drawn (RFC 0051, Security): every element of the allow list
/// (`ALLOWED_ELEMENTS`), every built-in function call of `ALLOWED_CALLS`, no timer, popup or font, no animation that never
/// ends, images only from files of the widget's folder (PNG or JPEG within the limits), and no more elements than
/// `MOST_ELEMENTS` with repeaters counted (an array it repeats over is counted when it is drawn), no text past `MOST_TEXT`.
/// A refusal starts with the file and line of what is refused; of what Slint's own files make (a std-widget), where the
/// widget uses it.
fn audit(definition: &ComponentDefinition, folder: &Path, served: &[Served], params: usize) -> Result<(), String> {
    use i_slint_compiler::expression_tree::{Callable, Expression, ImageReference};
    use i_slint_compiler::langtype::ElementType;
    use i_slint_compiler::object_tree::{recurse_elem_including_sub_components, visit_all_named_references_in_element, visit_element_expressions, Component, ElementRc, PropertyAnimation};
    let root = definition.root_component();
    // Every component it is made of: its own, those its elements are (a std-widget is one the compiler leaves whole), its
    // popups', the globals of its own files its expressions name (not Slint's style ones, which any Text without a color
    // names), and every element of each, each with its place.
    let mut components: Vec<(Rc<Component>, String)> = vec![(root.clone(), String::new())];
    let mut elements: Vec<(ElementRc, String)> = vec![];
    let mut k = 0;
    while let Some((c, from)) = components.get(k).cloned() {
        k += 1;
        let mut found: Vec<(ElementRc, String)> = vec![];
        recurse_elem_including_sub_components(&c, &from, &mut |e: &ElementRc, parent: &String| {
            let at = element_place(e, served).unwrap_or_else(|| parent.clone());
            found.push((e.clone(), at.clone()));
            at
        });
        let mut more: Vec<(Rc<Component>, String)> = c.popup_windows.borrow().iter().map(|p| (p.component.clone(), element_place(&p.parent_element, served).unwrap_or_else(|| from.clone()))).collect();
        for (e, at) in &found {
            more.extend(e.borrow().enclosing_component.upgrade().map(|c| (c, at.clone())));
            let mut base = e.borrow().base_type.clone();
            while let ElementType::Component(b) = base {
                base = b.root_element.borrow().base_type.clone();
                more.push((b, at.clone()));
            }
            visit_all_named_references_in_element(e, |r| {
                let named = r.element().borrow().enclosing_component.upgrade();
                more.extend(named.filter(|c| c.is_global() && element_place(&c.root_element, served).is_some()).map(|c| (c, at.clone())));
            });
        }
        for m in more {
            if !components.iter().any(|(x, _)| Rc::ptr_eq(x, &m.0)) {
                components.push(m);
            }
        }
        for e in found {
            if !elements.iter().any(|(x, _)| Rc::ptr_eq(x, &e.0)) {
                elements.push(e);
            }
        }
    }
    let mut refused: Option<String> = None;
    // The place of the element or component whose expressions `check` reads, for an expression that has none of its own.
    let here = RefCell::new(String::new());
    let mut check = |x: &Expression| {
        if refused.is_some() {
            return;
        }
        match x {
            Expression::FunctionCall { function: Callable::Builtin(b), source_location, .. } => {
                let name = format!("{b:?}");
                let name = name.split(['(', ' ', '{']).next().unwrap_or_default();
                if !ALLOWED_CALLS.contains(&name) {
                    refused = Some(format!("{}a widget may not call {name}", place(source_location, served).unwrap_or_else(|| here.borrow().clone())));
                }
            }
            Expression::ImageReference { resource_ref, source_location, .. } => {
                let why = match resource_ref {
                    ImageReference::Path(p) => {
                        let file = confined(folder, Path::new(p.as_str())).ok().filter(|p| std::fs::metadata(p).is_ok_and(|m| m.len() <= MOST_IMAGE));
                        match file.map(|f| pixels(&f)) {
                            None => Some(format!("an image that is not a file of at most {MOST_IMAGE} bytes in the widget's folder")),
                            Some(Err(why)) => Some(why),
                            Some(Ok(_)) => None,
                        }
                    }
                    ImageReference::Url(_) => Some("an image from a URL".into()),
                    _ => None,
                };
                refused = why.map(|why| format!("{}{why}", place(source_location, served).unwrap_or_else(|| here.borrow().clone())));
            }
            _ => {}
        }
    };
    for (c, from) in &components {
        let at = element_place(&c.root_element, served).unwrap_or_else(|| from.clone());
        if let Some(t) = c.timers.borrow().first() {
            let at = t.element.upgrade().and_then(|e| element_place(&e, served)).unwrap_or(at);
            return Err(format!("{at}a widget may not run a timer"));
        }
        if let Some(p) = c.popup_windows.borrow().first() {
            let at = element_place(&p.component.root_element, served).unwrap_or(at);
            return Err(format!("{at}a widget may not open a popup"));
        }
        if !c.init_code.borrow().font_registration_code.is_empty() {
            use i_slint_compiler::parser::SyntaxKind;
            let fonts = written(served, |_, n| {
                let file = n.child_token(SyntaxKind::StringLiteral).filter(|_| n.kind() == SyntaxKind::ImportSpecifier)?.text().to_lowercase();
                [".ttf\"", ".ttc\"", ".otf\""].iter().any(|x| file.ends_with(x)).then_some(file)
            });
            return Err(format!("{}a widget may not register a font", fonts.first().map_or(&at, |(at, _)| at)));
        }
        here.replace(at);
        for x in c.init_code.borrow().iter() {
            x.visit_recursive(&mut check);
        }
    }
    // The elements it can make, repeated ones counted through every level of nesting (a repeater in a repeater makes
    // the product of their counts), before one is made.
    let longest = elements.iter().fold(0usize, |most, (e, _)| {
        let mut most = most;
        visit_element_expressions(e, |x, _, _| {
            x.visit_recursive(&mut |y| {
                if let Expression::Array { values, .. } = y {
                    most = most.max(values.len());
                }
            })
        });
        most
    });
    let made = weight(&root.root_element, 1., longest, params);
    if made > MOST_ELEMENTS as f64 {
        let at = element_place(&heaviest(&root.root_element, 1., longest, params), served).unwrap_or_default();
        return Err(format!("{at}it can make about {made:.0} elements, more than {MOST_ELEMENTS}"));
    }
    // An animation ends: its iteration count is a number of zero or more written in the file (-1 runs for ever, and
    // would redraw the shell as long as the page is shown).
    let ends = |a: &ElementRc| match a.borrow().binding("iteration-count").map(|b| b.expression.clone()) {
        None => true,
        Some(mut x) => {
            while let Expression::Cast { from, .. } = x {
                x = *from;
            }
            matches!(x, Expression::NumberLiteral(n, _) if n >= 0.)
        }
    };
    let allowed: Vec<&str> = ALLOWED_ELEMENTS.iter().flat_map(|(_, names)| names.iter().copied()).collect();
    for (e, at) in &elements {
        // What it is made of: the native class the compiler resolved it to (through the components it inherits) and that
        // class's parents; an element of a component is checked as that component's elements are.
        let mut base = e.borrow().base_type.clone();
        while let ElementType::Component(c) = base {
            base = c.root_element.borrow().base_type.clone();
        }
        let window_root = e.borrow().enclosing_component.upgrade().is_some_and(|c| Rc::ptr_eq(&c.root_element, e) && (Rc::ptr_eq(&c, &root) || c.id == "OscairnWidget"));
        match base {
            ElementType::Native(n) if n.class_name == "WindowItem" && window_root => {}
            ElementType::Native(n) if !allowed.contains(&n.class_name.as_str()) => return Err(format!("{at}a widget may not have a {}", n.class_name)),
            ElementType::Builtin(b) => return Err(format!("{at}a widget may not have a {}", b.name)),
            _ => {}
        }
        let el = e.borrow();
        let animations: Vec<ElementRc> = el
            .bindings_including_synthetic()
            .filter_map(|(_, b)| b.borrow().animation.clone())
            .flat_map(|a| match a {
                PropertyAnimation::Static(a) => vec![a],
                PropertyAnimation::Transition { animations, .. } => animations.into_iter().map(|t| t.animation).collect(),
            })
            .chain(el.transitions.iter().flat_map(|t| t.property_animations.iter().map(|(_, _, a)| a.clone())))
            .collect();
        if let Some(a) = animations.iter().find(|a| !ends(a)) {
            return Err(format!("{}a widget may not run an animation that never ends", element_place(a, served).as_ref().unwrap_or(at)));
        }
        drop(el);
        here.replace(at.clone());
        visit_element_expressions(e, |x, _, _| x.visit_recursive(&mut check));
    }
    if let Some(why) = refused {
        return Err(why);
    }
    texts::bounded(&root.root_element, &elements)
}

/// How many times a repeater makes its element, at most: a count written in the file, an array's length, the
/// contract's arrays' (`params` bound parameters, 4,096 numbers a feed), or for any other array the longest the file
/// writes (an array cannot grow: `ArrayPush` and `ArrayInsert` are refused).
fn repeats(model: &i_slint_compiler::expression_tree::Expression, longest: usize, params: usize) -> f64 {
    use i_slint_compiler::expression_tree::Expression;
    let mut model = model;
    while let Expression::Cast { from, .. } = model {
        model = from;
    }
    match model {
        Expression::NumberLiteral(n, _) => n.max(0.),
        Expression::Array { values, .. } => values.len() as f64,
        // A count that is not written in the file: unbounded.
        _ if matches!(model.ty(), i_slint_compiler::langtype::Type::Int32 | i_slint_compiler::langtype::Type::Float32) => f64::INFINITY,
        _ => {
            let mut most = 0usize;
            model.visit_recursive(&mut |x| match x {
                Expression::Array { values, .. } => most = most.max(values.len()),
                Expression::PropertyReference(r) => {
                    most = most.max(match r.name().as_str() {
                        "values" | "texts" | "names" | "steps" | "waiting" => params,
                        "data" => MOST_NUMBERS,
                        _ => longest,
                    })
                }
                _ => {}
            });
            (if most == 0 { longest } else { most }) as f64
        }
    }
}

/// How many times `e` itself is made, at most: once unless it is repeated.
fn own_repeats(e: &i_slint_compiler::object_tree::ElementRc, longest: usize, params: usize) -> f64 {
    e.borrow().repeated.as_ref().map_or(1., |r| if r.is_conditional_element { 1. } else { repeats(&r.model, longest, params) })
}

/// The elements `e` and what it holds can make, `times` over (its repeaters' counts multiplied through the levels).
fn weight(e: &i_slint_compiler::object_tree::ElementRc, times: f64, longest: usize, params: usize) -> f64 {
    let times = times * own_repeats(e, longest, params);
    let mut made = times;
    for c in held(e) {
        made += weight(&c, times, longest, params);
        if made > MOST_ELEMENTS as f64 {
            break;
        }
    }
    made
}

/// The element whose repeats make more than `MOST_ELEMENTS`: the innermost that alone does, down from `e`.
fn heaviest(e: &i_slint_compiler::object_tree::ElementRc, times: f64, longest: usize, params: usize) -> i_slint_compiler::object_tree::ElementRc {
    let within = times * own_repeats(e, longest, params);
    match held(e).into_iter().find(|c| weight(c, within, longest, params) > MOST_ELEMENTS as f64) {
        Some(c) => heaviest(&c, within, longest, params),
        None => e.clone(),
    }
}

/// What an element holds: its own children, and those of the component it is (a repeated element's body, a component
/// of the widget's own), through every level of components.
fn held(e: &i_slint_compiler::object_tree::ElementRc) -> Vec<i_slint_compiler::object_tree::ElementRc> {
    use i_slint_compiler::langtype::ElementType;
    let e = e.borrow();
    let mut all = e.children.clone();
    if let ElementType::Component(c) = &e.base_type {
        all.extend(held(&c.root_element));
    }
    all
}

/// An image's size in pixels from its header, before anything decodes it: PNG or JPEG, at most `MOST_PIXELS`.
fn pixels(path: &Path) -> Result<u64, String> {
    use std::io::Read;
    let mut head = Vec::new();
    std::fs::File::open(path).and_then(|f| f.take(64 * 1024).read_to_end(&mut head)).map_err(|e| format!("an image: {e}"))?;
    let be = |b: &[u8]| b.iter().fold(0u64, |n, x| n << 8 | *x as u64);
    let size = if head.starts_with(b"\x89PNG\r\n\x1a\n") && head.len() >= 24 && &head[12..16] == b"IHDR" {
        Some(be(&head[16..20]) * be(&head[20..24]))
    } else if head.starts_with(&[0xff, 0xd8]) {
        // The frame header (SOF0 to SOF15, not DHT, JPG or DAC) gives the height and the width.
        let mut at = 2;
        let mut found = None;
        while at + 9 <= head.len() && head[at] == 0xff {
            let marker = head[at + 1];
            let length = be(&head[at + 2..at + 4]) as usize;
            if (0xc0..=0xcf).contains(&marker) && ![0xc4, 0xc8, 0xcc].contains(&marker) {
                found = Some(be(&head[at + 5..at + 7]) * be(&head[at + 7..at + 9]));
                break;
            }
            at += 2 + length;
        }
        found
    } else {
        None
    };
    match size {
        None => Err("an image that is not a PNG or a JPEG whose size is in its first 64 KiB".into()),
        Some(n) if n == 0 || n > MOST_PIXELS => Err(format!("an image of {n} pixels, more than {MOST_PIXELS}")),
        Some(n) => Ok(n),
    }
}

/// A widget file read for a page: what identifies its compiled definition, and where it is.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub plugin: String,
    pub version: String,
    /// The file (relative to its layout folder's `widgets/`, which its loader serves) and a digest of its contents (SipHash: the plugin, its
    /// version and the file name are in the key too, so a collision could only swap a plugin's own files).
    pub file: String,
    pub digest: u64,
    pub component: String,
    /// The host's own build: its version and its commit.
    pub build: (&'static str, &'static str),
    /// A vocabulary widget (the host's own, RFC 0051 step 9): compiled from an embedded source, no install check.
    pub vocabulary: bool,
}

/// A compiled widget that kept within the limits, and its stops.
pub struct Ready {
    pub key: Key,
    pub definition: ComponentDefinition,
    pub stops: Vec<Stop>,
}

/// What a page draws for a widget now.
pub enum Look {
    Ready(Rc<Ready>),
    /// Not compiled yet: its fallback is drawn, and `want` queues it.
    Waiting(Key, PathBuf),
    /// Its fallback, and why.
    Fallback(String),
}

struct Job {
    /// The window whose page asked for it, dropped when that window opens another page; none when the install check queued it.
    page: Option<slint::Weak<Shell>>,
    key: Key,
    folder: PathBuf,
    /// The size it is drawn at, in physical pixels, and the window's scale.
    size: (u32, u32),
    scale: f32,
    params: usize,
    feeds: usize,
    /// The entries of the selection it shares (0: none), each tried.
    choices: usize,
}

#[derive(Default)]
struct Runtime {
    /// The compiled definitions, the most recently used last. A page's widgets hold theirs (`Live`): those are not
    /// dropped while it is shown.
    cache: Vec<(Key, Rc<Ready>)>,
    /// Refused for the session, and why.
    failed: HashMap<Key, String>,
    /// Compiled since the page opened: each at most once a page, so a page never compiles again what the cache let go.
    compiled: std::collections::HashSet<Key>,
    queue: std::collections::VecDeque<Job>,
    /// Counts what the runtime finished (a compile, a refusal): a page whose widgets were waiting lays out again.
    epoch: u64,
    /// The windows that opened a plugin's page (several on a desktop, one per editor in a DAW).
    windows: Vec<slint::Weak<Shell>>,
    /// The drawn widgets, whose `Theme` follows their window's and which the watch looks at, and whose turn is next.
    watched: Vec<std::rc::Weak<Inner>>,
    turn: usize,
}

thread_local! {
    // The compiler's definitions cannot leave the UI thread: the runtime is the UI thread's.
    static RUNTIME: RefCell<Runtime> = RefCell::default();
    static TIMER: slint::Timer = slint::Timer::default();
    static WATCHER: slint::Timer = slint::Timer::default();
}

#[cfg(test)]
thread_local! {
    /// The shadow frames the watch has drawn, and the shadows it holds now (the tests' look at its cost).
    pub static SHADOW_FRAMES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The frames timed against the limits, every one (the tests' look at what the idle step costs).
    pub static CHECKED_FRAMES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times `Live::mark_restop` was called (on placed widget resize).
    pub static RESTOP_MARKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
/// The install check's verdict on a widget: passed (`true`) or none.
pub fn set_passed(key: &Key, passed: bool) {
    verdicts(|v| if passed { v.insert(verdict_key(key), String::new()) } else { v.remove(&verdict_key(key)) });
}

/// The watch's tick: drawn widgets whose inputs have been quiet let their shadows go; the next one in turn whose inputs
/// changed is checked (`Inner::watch`); a widget past a limit is its fallback.
fn watch_tick() {
    let watched: Vec<Rc<Inner>> = RUNTIME.with(|r| {
        let mut r = r.borrow_mut();
        r.watched.retain(|w| w.strong_count() > 0);
        r.watched.iter().filter_map(|w| w.upgrade()).collect()
    });
    if watched.is_empty() {
        WATCHER.with(|t| t.stop());
        return;
    }
    for w in &watched {
        if w.drawn.get() && w.changed.get().elapsed() >= QUIET {
            w.shadow.borrow_mut().take();
        }
    }
    let start = RUNTIME.with(|r| r.borrow().turn);
    let next = (0..watched.len()).map(|k| (start + k) % watched.len()).find(|&k| !watched[k].drawn.get() && !watched[k].tree().is_some_and(touched));
    if let Some(k) = next {
        RUNTIME.with(|r| r.borrow_mut().turn = k + 1);
        if let Err(why) = watched[k].watch() {
            refuse(&watched[k].ready.key, why);
        }
    }
}

/// The shadows the watch holds now.
#[cfg(test)]
pub fn shadows() -> usize {
    RUNTIME.with(|r| r.borrow().watched.iter().filter_map(|w| w.upgrade()).filter(|w| w.shadow.borrow().is_some()).count())
}

const BUILD: (&str, &str) = (env!("CARGO_PKG_VERSION"), match option_env!("OSCAIRN_SOURCE_COMMIT") {
    Some(c) => c,
    None => "",
});

/// Whether both are the same window, still open.
fn same_window(a: &slint::Weak<Shell>, b: &slint::Weak<Shell>) -> bool {
    matches!((a.upgrade(), b.upgrade()), (Some(a), Some(b)) if std::ptr::eq(a.window(), b.window()))
}

/// A plugin's page opened in the window `ui`: what it compiles, it compiles once.
pub fn page_opened(ui: &slint::Weak<Shell>) {
    RUNTIME.with(|r| {
        let mut r = r.borrow_mut();
        r.compiled.clear();
        r.queue.retain(|j| j.page.as_ref().is_none_or(|p| !same_window(p, ui)));
        r.windows.retain(|w| w.upgrade().is_some() && !same_window(w, ui));
        r.windows.push(ui.clone());
    });
}

/// How long the shell must have had no input before it compiles a widget (the owner, 2026-12-15: never when a page
/// opens, only while the shell is idle).
const QUIET_INPUT: Duration = Duration::from_secs(1);

thread_local! {
    /// The person's last input (a key, the dial, a knob, a press).
    static LAST_INPUT: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    /// A check of the installed widgets is running (`check_installed` on a thread of its own).
    static CHECKING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The widgets a page asked for that had no verdict: a check is asked once for each.
    static ASKED: RefCell<std::collections::HashSet<Key>> = RefCell::default();
}

#[cfg(test)]
thread_local! {
    /// The runtime tests' widgets are fixtures nobody installed: drawn without a verdict unless a test says otherwise.
    pub static UNCHECKED_ALLOWED: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// The person did something: the idle compile waits.
pub fn input() {
    LAST_INPUT.with(|l| l.set(Some(Instant::now())));
}

/// The shell as if nobody had touched it yet.
#[cfg(test)]
pub fn forget_input() {
    LAST_INPUT.with(|l| l.set(None));
}

/// Whether the shell has had no input for `QUIET_INPUT`.
pub fn quiet() -> bool {
    LAST_INPUT.with(|l| l.get().is_none_or(|t| t.elapsed() >= QUIET_INPUT))
}

/// Whether a check of the installed widgets is running, and marks one started or ended.
pub fn checking() -> bool {
    CHECKING.with(|c| c.get())
}

pub fn set_checking(on: bool) {
    CHECKING.with(|c| c.set(on));
}

/// The embedded source of a vocabulary widget (RFC 0051 step 9, the host's own).
fn vocabulary_source(name: &str) -> Option<&'static str> {
    match name {
        "adsr" => Some(include_str!("../slint/widgets/vocabulary/adsr.slint")),
        _ => None,
    }
}

/// Whether a widget may be compiled in the shell: the install check passed it, this file and this build.
fn passed(key: &Key) -> bool {
    if key.vocabulary {
        return true;
    }
    #[cfg(test)]
    if UNCHECKED_ALLOWED.with(|u| u.get()) && verdicts(|v| !v.contains_key(&verdict_key(key))) {
        return true;
    }
    verdicts(|v| v.get(&verdict_key(key)).is_some_and(String::is_empty))
}

/// What `widget` of a plugin's layout draws now. Reads the file (a regular file in the folder, at most `MOST_BYTES`);
/// compiles nothing.
pub fn look(plugin: &str, version: &str, layouts: Option<&Path>, widget: &crate::plugin_layout::Widget) -> Look {
    if !API.contains(&widget.api) {
        return Look::Fallback(format!("widget API version {} is not supported", widget.api));
    }
    // A vocabulary widget (the host's own, RFC 0051 step 9): compiled from an embedded source, no install check.
    if let Some(vocab_name) = widget.source.strip_prefix(oscairn_layout::VOCABULARY_PREFIX) {
        let Some(source) = vocabulary_source(vocab_name) else {
            return Look::Fallback(format!("unknown vocabulary widget: {vocab_name}"));
        };
        use std::hash::{Hash, Hasher};
        let mut h = std::hash::DefaultHasher::new();
        source.hash(&mut h);
        let key = Key {
            plugin: "oscairn".into(),
            version: BUILD.0.into(),
            file: format!("{vocab_name}.slint"),
            digest: h.finish(),
            component: widget.component.clone(),
            build: BUILD,
            vocabulary: true,
        };
        return RUNTIME.with(|r| {
            let mut r = r.borrow_mut();
            if let Some(why) = r.failed.get(&key) {
                return Look::Fallback(why.clone());
            }
            match r.cache.iter().position(|(k, _)| *k == key) {
                Some(at) => {
                    let hit = r.cache.remove(at);
                    let ready = hit.1.clone();
                    r.cache.push(hit);
                    Look::Ready(ready)
                }
                None if r.compiled.contains(&key) => Look::Fallback("compiled once for this page already".into()),
                None => Look::Waiting(key, PathBuf::from(VOCABULARY_DIR)),
            }
        });
    }
    let Some(layouts) = layouts else { return Look::Fallback("the plugin's folder is not known".into()) };
    // The source names a file under its own layout folder's widgets/ (`Layouts/widgets/` or `Layouts/<id>/widgets/`),
    // and that folder is all the widget's loader serves: no other plugin's widgets, nothing else.
    let (Some(_), Some(file)) = (oscairn_layout::widget_file(layouts, &widget.source), widget.source.strip_prefix("widgets/")) else {
        return Look::Fallback(format!("{} is not under its layout folder's widgets/", widget.source));
    };
    let Some(folder) = layouts.join(oscairn_layout::WIDGETS).canonicalize().ok() else { return Look::Fallback(format!("{}: no widgets folder", widget.source)) };
    let text = match confined(&folder, &folder.join(file)).and_then(|p| read_limited(&p)) {
        Ok(t) => t,
        Err(e) => return Look::Fallback(format!("{}: {e}", widget.source)),
    };
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    text.hash(&mut h);
    let key = Key { plugin: plugin.into(), version: version.into(), file: file.into(), digest: h.finish(), component: widget.component.clone(), build: BUILD, vocabulary: false };
    if let Some(why) = refused_at_install(&key) {
        return Look::Fallback(format!("refused when it was installed: {why}"));
    }
    // Never compiled in the shell without the check's pass for this file and this host: a host update, a plugin placed
    // by hand, a check still running. Its fallback, and a check asked (once).
    if !passed(&key) {
        if ASKED.with(|a| a.borrow_mut().insert(key.clone())) {
            installed();
        }
        return Look::Fallback("not checked yet; it is drawn once the host has checked it".into());
    }
    RUNTIME.with(|r| {
        let mut r = r.borrow_mut();
        if let Some(why) = r.failed.get(&key) {
            return Look::Fallback(why.clone());
        }
        match r.cache.iter().position(|(k, _)| *k == key) {
            Some(at) => {
                let hit = r.cache.remove(at);
                let ready = hit.1.clone();
                r.cache.push(hit);
                Look::Ready(ready)
            }
            None if r.compiled.contains(&key) => Look::Fallback("compiled once for this page already".into()),
            None => Look::Waiting(key, folder),
        }
    })
}

/// A logical size in physical pixels, each side 1 to `MOST_SIDE` (NaN: 1).
fn physical(size: (f32, f32), scale: f32) -> (u32, u32) {
    let side = |n: f32| ((n * scale).round() as u32).clamp(1, MOST_SIDE);
    (side(size.0), side(size.1))
}

/// Queues a waiting widget for the idle compile, at the size it will be drawn (logical pixels; the window's scale
/// makes them physical) with `params` bound parameters and `feeds` feeds, sharing a selection of `choices` entries (0: none).
pub fn want(ui: &Shell, key: Key, folder: PathBuf, size: (f32, f32), params: usize, feeds: usize, choices: usize) {
    let scale = ui.window().scale_factor();
    let size = physical(size, scale);
    RUNTIME.with(|r| {
        let mut r = r.borrow_mut();
        let page = ui.as_weak();
        if !r.queue.iter().any(|j| j.key == key && j.page.as_ref().is_none_or(|p| same_window(p, &page))) && !r.compiled.contains(&key) {
            r.queue.push_back(Job { page: Some(page), key, folder, size, scale, params, feeds, choices });
        }
    });
    start_idle();
}

/// The idle compile's timer: a tick compiles the next queued widget once the shell has had no input for `QUIET_INPUT`.
fn start_idle() {
    TIMER.with(|t| {
        if !t.running() {
            t.start(slint::TimerMode::Repeated, IDLE, || {
                if quiet() && !idle() {
                    TIMER.with(|t| t.stop());
                }
            });
        }
    });
}

/// A widget the install check passed, which the shell may compile ahead of its page (`precompile`).
#[derive(Debug)]
pub struct Passed {
    pub key: Key,
    pub folder: PathBuf,
    pub size: (u32, u32),
    pub params: usize,
    pub feeds: usize,
    pub choices: usize,
}

/// Widgets the install check passed, compiled while the shell is idle, up to the cache's `CACHED`, so their pages draw
/// them at once. shortcut: in the order the check found them, not the open Performance's first.
pub fn precompile(passed: Vec<Passed>) {
    RUNTIME.with(|r| {
        let mut r = r.borrow_mut();
        let room = CACHED.saturating_sub(r.cache.len() + r.queue.len());
        let new: Vec<Passed> = passed.into_iter().filter(|p| !r.cache.iter().any(|(k, _)| *k == p.key) && !r.queue.iter().any(|j| j.key == p.key)).take(room).collect();
        for p in new {
            r.queue.push_back(Job { page: None, key: p.key, folder: p.folder, size: p.size, scale: 1., params: p.params, feeds: p.feeds, choices: p.choices });
        }
    });
    start_idle();
}

/// What the runtime has finished so far (see `Runtime::epoch`).
pub fn epoch() -> u64 {
    RUNTIME.with(|r| r.borrow().epoch)
}

/// The idle step: compiles the next queued widget and tries it at its size; a page showing it lays out again.
/// Whether there was one.
pub fn idle() -> bool {
    let Some(job) = RUNTIME.with(|r| r.borrow_mut().queue.pop_front()) else { return false };
    let done = RUNTIME.with(|r| {
        let mut r = r.borrow_mut();
        let done = r.cache.iter().any(|(k, _)| *k == job.key) || r.failed.contains_key(&job.key) || r.compiled.contains(&job.key);
        if job.page.is_some() {
            r.compiled.insert(job.key.clone());
        }
        done
    }) || !passed(&job.key);
    if !done {
        let outcome = compile_widget_for(&job.folder, &job.key.file, &job.key.component, job.params).and_then(|(definition, _)| {
            // The install check's child process already tried one it passed whole: here its stops alone, a frame or two, so
            // the UI thread never stalls on the sweep (#969). Its frames are timed again as it draws (`watch`).
            let whole = !verdicts(|v| v.get(&verdict_key(&job.key)).is_some_and(String::is_empty));
            let stops = guard("trial", || trial(&definition, &job, whole))?;
            Ok(Rc::new(Ready { key: job.key.clone(), definition, stops }))
        });
        RUNTIME.with(|r| {
            let mut r = r.borrow_mut();
            match outcome {
                Ok(ready) => {
                    r.cache.push((job.key, ready));
                    // The least recently used that no page holds goes; a page holds at most `CACHED`.
                    if r.cache.len() > CACHED {
                        if let Some(at) = r.cache.iter().position(|(_, ready)| Rc::strong_count(ready) == 1) {
                            r.cache.remove(at);
                            trim();
                        }
                    }
                }
                Err(why) => {
                    r.failed.insert(job.key, why);
                }
            }
            r.epoch += 1;
        });
    }
    relayout();
    true
}

/// Every window's page lays out again (what the runtime finished or refused changed what it draws), after the event: a page
/// may be the one feeding or calling the widget refused, and is in use until it returns.
fn relayout() {
    slint::Timer::single_shot(Duration::ZERO, || {
        let windows = RUNTIME.with(|r| r.borrow().windows.clone());
        for ui in windows.iter().filter_map(|w| w.upgrade()) {
            ui.global::<crate::GridState>().invoke_resized();
        }
    });
}

/// A drawn widget broke a limit: its fallback, for the rest of the session.
fn refuse(key: &Key, why: String) {
    RUNTIME.with(|r| {
        let mut r = r.borrow_mut();
        r.failed.insert(key.clone(), why);
        r.cache.retain(|(k, _)| k != key);
        r.epoch += 1;
    });
    trim();
    relayout();
}

/// A definition dropped from the cache frees its memory (measured, RFC 0051 Device cost); glibc keeps the freed pages
/// in its heap until asked to return them.
fn trim() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::malloc_trim(0);
    }
}

/// A widget drawn alone in a window of its own (the trial, and a drawn widget's shadow, whose frames are timed).
struct Alone {
    window: Rc<slint::platform::software_renderer::MinimalSoftwareWindow>,
    instance: ComponentInstance,
    contract: Contract,
    size: (u32, u32),
    buffer: Vec<slint::platform::software_renderer::Rgb565Pixel>,
    /// The pixels the last frame repainted.
    painted: u64,
}

impl Alone {
    fn new(definition: &ComponentDefinition, params: usize, feeds: usize, size: (u32, u32), scale: f32) -> Result<Alone, String> {
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel};
        use slint::platform::WindowAdapter;
        let area = size.0.checked_mul(size.1).filter(|&n| u64::from(n) <= MOST_AREA).ok_or_else(|| format!("{}x{} pixels, more than {MOST_AREA}", size.0, size.1))?;
        // Repainting only what changed, as the shell's own window does: a frame costs what the shell's would.
        let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
        window.window().dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: scale });
        window.set_size(slint::PhysicalSize::new(size.0, size.1));
        let instance = definition.create_with_existing_window(window.window()).map_err(|e| format!("no instance: {e}"))?;
        let contract = Contract::new(definition, params, feeds);
        contract.bind(&instance, None);
        instance.show().map_err(|e| format!("not shown: {e}"))?;
        Ok(Alone { window, instance, contract, size, buffer: vec![Rgb565Pixel::default(); area as usize], painted: 0 })
    }

    /// A frame of what changed, and how long it took.
    fn frame(&mut self) -> Duration {
        let t = Instant::now();
        let (buffer, w, painted) = (&mut self.buffer, self.size.0 as usize, &mut self.painted);
        *painted = 0;
        self.window.draw_if_needed(|r| *painted = r.render(buffer, w).iter().map(|(_, s)| u64::from(s.width) * u64::from(s.height)).sum());
        t.elapsed()
    }

    /// A frame within the limits, or why not.
    fn checked_frame(&mut self) -> Result<(), String> {
        #[cfg(test)]
        CHECKED_FRAMES.with(|n| n.set(n.get() + 1));
        let took = self.frame();
        #[cfg(test)]
        let cap = FRAME_CAP.with(std::cell::Cell::get);
        #[cfg(not(test))]
        let cap = MOST_FRAME;
        if took > cap {
            return Err(format!("a frame took {:.1} ms at {}x{}, more than {} ms", ms(took), self.size.0, self.size.1, cap.as_millis()));
        }
        let n = elements_of(slint::platform::WindowAdapter::window(&*self.window));
        if n > MOST_ELEMENTS {
            return Err(format!("{n} elements, more than {MOST_ELEMENTS}"));
        }
        Ok(())
    }
}

/// The widget tried in a window of its own at its size, with every input the host gives it: each value changing, the
/// longest value texts, the step counts and a waiting control, each feed as long as one may be and all of it changing,
/// the cursor on no stop and then on each, each entry of the selection it shares chosen. Its elements counted, its frames
/// timed and its stops checked after each change. Its stops at the first, or why it shows its fallback. Not `whole`: the
/// first change alone, for its stops.
fn trial(definition: &ComponentDefinition, job: &Job, whole: bool) -> Result<Vec<Stop>, String> {
    let mut alone = Alone::new(definition, job.params, job.feeds, job.size, job.scale)?;
    let instance_items = |a: &Alone| i_slint_core::window::WindowInner::from_pub(slint::platform::WindowAdapter::window(&*a.window)).try_component().map(i_slint_core::item_tree::ItemRc::new_root);
    if instance_items(&alone).is_some_and(foreign_item) {
        return Err("an element the widget API does not allow".into());
    }
    alone.contract.set_names(&(0..job.params).map(|i| format!("Parameter {}", i + 1)).collect::<Vec<_>>());
    alone.checked_frame()?;
    let texts = vec![TRIAL_TEXT.to_string(); job.params];
    let steps = vec![128; job.params];
    let waiting = vec![0.25; job.params];
    let values = |f: usize| -> Vec<f64> { (0..job.params).map(|i| 0.5 + 0.45 * ((f * 7 + i) as f64).sin()).collect() };
    let data = |f: usize| -> Vec<Numbers> { (0..job.feeds.min(MOST_FEEDS)).map(|k| (0..MOST_NUMBERS).map(|i| ((f * 7 + k + i) as f64 * 0.1).sin()).collect()).collect() };
    for f in 0..if whole { 4 } else { 1 } {
        alone.contract.update(Some(&alone.instance), &values(f), &texts, &steps, &waiting, &data(f), -1, -1);
        alone.checked_frame()?;
        stops(&alone.instance, job.params)?;
    }
    let stops = stops(&alone.instance, job.params)?;
    if !whole {
        let _ = alone.instance.hide();
        return Ok(stops);
    }
    // The cursor on each stop and each entry chosen, together where both have one: a frame for the more of them.
    let choices = job.choices.min(oscairn_layout::SELECTIONS);
    for k in 0..stops.len().max(choices) {
        let focused = if k < stops.len() { k as i32 } else { -1 };
        let selected = if choices == 0 { -1 } else { k.min(choices - 1) as i32 };
        alone.contract.update(Some(&alone.instance), &values(k + 4), &texts, &steps, &waiting, &data(k + 4), focused, selected);
        alone.checked_frame()?;
        self::stops(&alone.instance, job.params)?;
    }
    let _ = alone.instance.hide();
    Ok(stops)
}

/// The first bound parameter whose change alone repaints the widget's whole rectangle (nine tenths of it: a margin is not
/// bounding a shape), which is what a frame costs on a device (RFC 0051, Device cost).
/// shortcut: a layout's widgets share `left` for this, and what is past it is not tried, so the check keeps within its
/// time; more of it when a layout of many slow widgets matters.
fn repaints_whole(definition: &ComponentDefinition, job: &Job, left: &mut Duration) -> Result<Option<usize>, String> {
    let mut alone = Alone::new(definition, job.params, job.feeds, job.size, job.scale)?;
    alone.contract.set_names(&(0..job.params).map(|i| format!("Parameter {}", i + 1)).collect::<Vec<_>>());
    let texts = vec![TRIAL_TEXT.to_string(); job.params];
    let (steps, waiting) = (vec![0; job.params], vec![-1.; job.params]);
    let mut values = vec![0.3; job.params];
    alone.contract.update(Some(&alone.instance), &values, &texts, &steps, &waiting, &[], -1, -1);
    alone.frame();
    for i in 0..job.params {
        if left.is_zero() {
            break;
        }
        values[i] = 0.7;
        alone.contract.update(Some(&alone.instance), &values, &texts, &steps, &waiting, &[], -1, -1);
        *left = left.saturating_sub(alone.frame());
        if alone.painted * 10 >= u64::from(job.size.0) * u64::from(job.size.1) * 9 {
            return Ok(Some(i));
        }
    }
    let _ = alone.instance.hide();
    Ok(None)
}

/// The elements under `root`, `root` counted: past `MOST_ELEMENTS` the count stops. Its repeaters are made as it goes.
fn count(root: i_slint_core::item_tree::ItemRc) -> usize {
    let mut stack: Vec<_> = root.first_child().into_iter().collect();
    let mut n = 1;
    while let Some(item) = stack.pop() {
        n += 1;
        if n > MOST_ELEMENTS {
            break;
        }
        stack.extend(item.first_child());
        stack.extend(item.next_sibling());
    }
    n
}

/// The elements of a window's item tree.
fn elements_of(window: &slint::Window) -> usize {
    i_slint_core::window::WindowInner::from_pub(window).try_component().map_or(0, |root| count(i_slint_core::item_tree::ItemRc::new_root(root)))
}

/// Whether a touch holds one of the widget's touch areas now (`pressed` is the touch's, not the widget's to set).
fn touched(root: i_slint_core::item_tree::ItemRc) -> bool {
    let mut stack: Vec<_> = vec![root.clone()];
    let mut n = 0;
    while let Some(item) = stack.pop() {
        n += 1;
        if n > MOST_ELEMENTS + 1 {
            break;
        }
        if item.downcast::<i_slint_core::items::TouchArea>().is_some_and(|t| t.as_pin_ref().pressed()) {
            return true;
        }
        stack.extend(item.first_child());
        if n > 1 {
            stack.extend(item.next_sibling());
        }
    }
    false
}

/// The widget's `stops`, checked: at most `MOST_STOPS`, each inside the widget, labeled, naming a bound parameter.
/// None listed: the whole widget is one stop on its first parameter (RFC 0051, Focus stops); none with no parameters.
fn stops(instance: &ComponentInstance, params: usize) -> Result<Vec<Stop>, String> {
    let listed = match instance.get_property("stops") {
        Ok(Value::Model(m)) => m.iter().take(MOST_STOPS + 1).collect::<Vec<_>>(),
        _ => vec![],
    };
    if listed.len() > MOST_STOPS {
        return Err(format!("more than {MOST_STOPS} stops"));
    }
    if listed.is_empty() {
        return Ok(if params > 0 { vec![Stop { x: 0., y: 0., w: 1., h: 1., label: String::new(), adjust: false, index: 0 }] } else { vec![] });
    }
    listed
        .iter()
        .enumerate()
        .map(|(k, v)| {
            let Value::Struct(s) = v else { return Err(format!("stop {k} is not a Stop")) };
            let num = |f: &str| match s.get_field(f) {
                Some(Value::Number(n)) if n.is_finite() => Ok(*n as f32),
                _ => Err(format!("stop {k} has no {f}")),
            };
            let text = |f: &str| match s.get_field(f) {
                Some(Value::String(t)) => t.to_string(),
                _ => String::new(),
            };
            let index = num("index")?;
            let stop = Stop { x: num("x")?, y: num("y")?, w: num("w")?, h: num("h")?, label: text("label"), adjust: text("kind") == "adjust", index: index.max(0.) as usize };
            if stop.x < 0. || stop.y < 0. || stop.w <= 0. || stop.h <= 0. || stop.x + stop.w > 1.001 || stop.y + stop.h > 1.001 {
                return Err(format!("stop {k} is not inside the widget"));
            }
            if stop.label.is_empty() {
                return Err(format!("stop {k} has no label"));
            }
            if index < 0. || stop.index >= params {
                return Err(format!("stop {k} names no bound parameter"));
            }
            if !stop.adjust && text("kind") != "value" {
                return Err(format!("stop {k}'s kind is not value or adjust"));
            }
            Ok(stop)
        })
        .collect()
}

/// What a widget asks of the host (its `set`, `begin`, `end`, `select` and `choose`), by bound parameter, stop or entry.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Set(usize, f64),
    Begin(usize),
    End(usize),
    Select(usize),
    Choose(usize),
}

/// A `Model<Data = Value>` whose `ModelTracker::track_row_data_changes(row)` tracks each row independently, so changing
/// one bound parameter marks dirty only the elements that read that index rather than every element in the widget that
/// reads any index of the array (`VecModel`'s `ModelNotify` shares one dirty property across all rows).
struct RowTrackedModel {
    rows: RefCell<Vec<Value>>,
    dirty: RefCell<Vec<std::pin::Pin<Box<i_slint_core::Property<()>>>>>,
    notify: i_slint_core::model::ModelNotify,
}

impl RowTrackedModel {
    fn filled(value: Value, n: usize) -> Rc<RowTrackedModel> {
        Rc::new(RowTrackedModel {
            rows: RefCell::new(vec![value; n]),
            dirty: RefCell::new((0..n).map(|_| Box::pin(i_slint_core::Property::default())).collect()),
            notify: i_slint_core::model::ModelNotify::default(),
        })
    }

    fn empty() -> Rc<RowTrackedModel> {
        Self::filled(Value::Void, 0)
    }

    fn resize_and_reset(&self, to: Vec<Value>) {
        let len = to.len();
        *self.rows.borrow_mut() = to;
        {
            let mut dirty = self.dirty.borrow_mut();
            for p in dirty.iter() {
                p.as_ref().mark_dirty();
            }
            dirty.resize_with(len, || Box::pin(i_slint_core::Property::default()));
        }
        self.notify.reset();
    }

    fn mark_row(&self, row: usize) {
        if let Some(p) = self.dirty.borrow().get(row) {
            p.as_ref().mark_dirty();
        }
        self.notify.row_changed(row);
    }

    fn put_numbers(&self, to: &[f64]) {
        if self.rows.borrow().len() != to.len() {
            self.resize_and_reset(to.iter().map(|&v| Value::Number(v)).collect());
            return;
        }
        let mut changed = Vec::new();
        {
            let mut rows = self.rows.borrow_mut();
            for (i, &v) in to.iter().enumerate() {
                let next = Value::Number(v);
                if rows[i] != next {
                    rows[i] = next;
                    changed.push(i);
                }
            }
        }
        for i in changed {
            self.mark_row(i);
        }
    }

    fn put_i32s(&self, to: &[i32]) {
        if self.rows.borrow().len() != to.len() {
            self.resize_and_reset(to.iter().map(|&v| Value::Number(v as f64)).collect());
            return;
        }
        let mut changed = Vec::new();
        {
            let mut rows = self.rows.borrow_mut();
            for (i, &v) in to.iter().enumerate() {
                let next = Value::Number(v as f64);
                if rows[i] != next {
                    rows[i] = next;
                    changed.push(i);
                }
            }
        }
        for i in changed {
            self.mark_row(i);
        }
    }

    fn put_strings(&self, to: &[String]) {
        let to: Vec<&str> = to.iter().map(|t| cut(t)).collect();
        if self.rows.borrow().len() != to.len() {
            self.resize_and_reset(to.iter().map(|&t| Value::String(t.into())).collect());
            return;
        }
        let mut changed = Vec::new();
        {
            let mut rows = self.rows.borrow_mut();
            for (i, &t) in to.iter().enumerate() {
                let same = matches!(&rows[i], Value::String(s) if s.as_str() == t);
                if !same {
                    rows[i] = Value::String(t.into());
                    changed.push(i);
                }
            }
        }
        for i in changed {
            self.mark_row(i);
        }
    }
}

impl i_slint_core::model::ModelTracker for RowTrackedModel {
    fn attach_peer(&self, peer: i_slint_core::model::ModelPeer) {
        self.notify.attach_peer(peer);
    }

    fn track_row_count_changes(&self) {
        self.notify.track_row_count_changes();
    }

    fn track_row_data_changes(&self, row: usize) {
        if let Some(p) = self.dirty.borrow().get(row) {
            p.as_ref().get();
        } else {
            self.notify.track_row_count_changes();
        }
    }
}

impl Model for RowTrackedModel {
    type Data = Value;

    fn row_count(&self) -> usize {
        self.rows.borrow().len()
    }

    fn row_data(&self, row: usize) -> Option<Self::Data> {
        self.rows.borrow().get(row).cloned()
    }

    fn set_row_data(&self, row: usize, data: Self::Data) {
        {
            let mut rows = self.rows.borrow_mut();
            let Some(slot) = rows.get_mut(row) else { return };
            if *slot == data {
                return;
            }
            *slot = data;
        }
        self.mark_row(row);
    }

    fn model_tracker(&self) -> &dyn i_slint_core::model::ModelTracker {
        self
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// A value text as a widget is given it: at most `MOST_VALUE_TEXT` bytes, cut at a character's edge.
pub fn cut(text: &str) -> &str {
    text.get(..text.floor_char_boundary(MOST_VALUE_TEXT)).unwrap_or(text)
}

/// The contract's inputs as models the host changes in place, and the names the widget declares (only those are set).
struct Contract {
    declared: Vec<String>,
    values: Rc<RowTrackedModel>,
    texts: Rc<RowTrackedModel>,
    steps: Rc<RowTrackedModel>,
    waiting: Rc<RowTrackedModel>,
    data: Rc<RowTrackedModel>,
    names: Rc<RowTrackedModel>,
    /// The feeds in `data`, each a model of its own: new numbers redraw only what reads them.
    feeds: Vec<Rc<RowTrackedModel>>,
}

fn model(m: &Rc<RowTrackedModel>) -> Value {
    Value::Model(ModelRc::from(m.clone() as Rc<dyn Model<Data = Value>>))
}

impl Contract {
    fn new(definition: &ComponentDefinition, params: usize, feeds: usize) -> Contract {
        let declared = definition.properties().map(|(n, _)| n).chain(definition.callbacks()).map(|n| n.replace('_', "-")).collect();
        let feeds: Vec<_> = (0..feeds.min(MOST_FEEDS)).map(|_| RowTrackedModel::empty()).collect();
        let data = RowTrackedModel::empty();
        data.resize_and_reset(feeds.iter().map(model).collect());
        Contract {
            declared,
            values: RowTrackedModel::filled(Value::Number(0.), params),
            texts: RowTrackedModel::filled(Value::String("".into()), params),
            steps: RowTrackedModel::filled(Value::Number(0.), params),
            waiting: RowTrackedModel::filled(Value::Number(-1.), params),
            data,
            names: RowTrackedModel::filled(Value::String("".into()), params),
            feeds,
        }
    }

    fn has(&self, name: &str) -> bool {
        self.declared.iter().any(|d| d == name)
    }

    fn set_names(&self, to: &[String]) {
        self.names.put_strings(to);
    }

    /// The inputs bound to a new instance, its `Theme` the host's (the library's own without a window).
    fn bind(&self, instance: &ComponentInstance, ui: Option<(&Shell, &[(String, String)])>) {
        for (name, m) in INPUTS.into_iter().zip([&self.values, &self.texts, &self.steps, &self.waiting, &self.data, &self.names]) {
            if self.has(name) {
                let _ = instance.set_property(name, model(m));
            }
        }
        for name in &INPUTS[6..] {
            if self.has(name) {
                let _ = instance.set_property(name, Value::Number(-1.));
            }
        }
        if let Some((ui, palette)) = ui {
            theme(instance, ui, palette);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn update(&self, instance: Option<&ComponentInstance>, values: &[f64], texts: &[String], steps: &[i32], waiting: &[f64], data: &[Numbers], focused: i32, selected: i32) {
        self.values.put_numbers(values);
        for (feed, to) in self.feeds.iter().zip(data) {
            feed.put_numbers(to);
        }
        if !texts.is_empty() {
            self.texts.put_strings(texts);
        }
        if !steps.is_empty() {
            self.steps.put_i32s(steps);
        }
        if !waiting.is_empty() {
            self.waiting.put_numbers(waiting);
        }
        if let Some(instance) = instance {
            for (name, n) in [("focused", focused), ("selected", selected)] {
                if self.has(name) && instance.get_property(name).ok() != Some(Value::Number(n as f64)) {
                    let _ = instance.set_property(name, Value::Number(n as f64));
                }
            }
        }
    }
}

/// The host's theme into an instance's `Theme` (the library's names; RFC 0051, Theming), with the layout's `palette`
/// where the theme allows its color (`theme::palette_color`): the accent, positive and danger colors. The inks, the
/// surfaces and the cursor's color stay the theme's, so its text contrast holds.
fn theme(instance: &ComponentInstance, ui: &Shell, palette: &[(String, String)]) {
    let t = ui.global::<crate::Theme>();
    let own = |name: &str| palette.iter().find(|p| p.0 == name).and_then(|p| crate::theme::palette_color(&p.1, &[t.get_background(), t.get_surface()]));
    let accent = own("accent");
    let color = |c: slint::Color| Value::Brush(slint::Brush::SolidColor(c));
    let length = |l: f32| Value::Number(l as f64);
    let operators: Vec<Value> = t.get_operators().iter().map(color).collect();
    let set: [(&str, Value); 23] = [
        ("background", color(t.get_background())),
        ("surface", color(t.get_surface())),
        ("raised", color(t.get_raised())),
        ("border", color(t.get_border())),
        ("ink", color(t.get_text())),
        ("muted", color(t.get_muted())),
        ("accent", color(accent.unwrap_or(t.get_accent()))),
        ("on-accent", color(accent.map_or(t.get_on_accent(), crate::theme::contrasting))),
        ("focus", color(t.get_focus())),
        ("positive", color(own("positive").unwrap_or(t.get_positive()))),
        ("danger", color(own("danger").unwrap_or(t.get_danger()))),
        ("operators", Value::Model(ModelRc::new(VecModel::from(operators)))),
        ("stroke", length(t.get_cursor_width())),
        ("hair", length(t.get_hair())),
        ("radius", length(t.get_radius())),
        ("small", length(t.get_small())),
        ("body", length(t.get_body())),
        ("title", length(t.get_title())),
        ("gap", length(t.get_gap())),
        ("pad", length(t.get_pad())),
        ("font-scale", Value::Number(t.get_font_scale() as f64)),
        ("spacing", Value::Number(t.get_spacing() as f64)),
        ("dark", Value::Bool(t.get_dark())),
    ];
    for (name, value) in set {
        if instance.get_global_property("Theme", name).ok().as_ref() != Some(&value) {
            let _ = instance.set_global_property("Theme", name, value);
        }
    }
}

/// A window's theme changed: every widget drawn in it takes it.
pub fn retheme(ui: &Shell) {
    let window = ui.as_weak();
    let drawn: Vec<Rc<Inner>> = RUNTIME.with(|r| r.borrow().watched.iter().filter_map(|w| w.upgrade()).filter(|w| same_window(&w.ui, &window)).collect());
    for live in drawn {
        if let Some(instance) = live.instance.borrow().as_ref() {
            let _ = guard("theme", || {
                theme(instance, ui, &live.palette);
                Ok(())
            });
        }
    }
}

pub use crate::plugin_layout::{Numbers, MOST_FEEDS, MOST_NUMBERS};

/// A widget's inputs: values, texts, step counts, waiting controls, feeds, the stop the cursor is on and the selection's entry.
type Inputs = (Vec<f64>, Vec<String>, Vec<i32>, Vec<f64>, Vec<Numbers>, i32, i32);

/// A drawn widget's state, shared with its factory, its callbacks and its watch.
struct Inner {
    ready: Rc<Ready>,
    params: usize,
    feeds: usize,
    contract: Contract,
    /// The layout's `palette`.
    palette: Vec<(String, String)>,
    instance: RefCell<Option<ComponentInstance>>,
    /// Its stops as last read (its trial's until the instance is made), and whether they are to be read again.
    stops: RefCell<Vec<Stop>>,
    restop: std::cell::Cell<bool>,
    /// Where the shell's tree embeds it: the ComponentContainer's tree and index.
    at: RefCell<Option<(i_slint_core::item_tree::ItemTreeWeak, u32)>>,
    events: RefCell<Vec<Event>>,
    /// Whether a `Timer::single_shot(ZERO)` to drain widget input is already queued.
    pending: Rc<std::cell::Cell<bool>>,
    /// The host is calling it (`adjust`, `activate`): what it asks meanwhile answers the person's input.
    calling: std::cell::Cell<bool>,
    /// The inputs last given, whether the watch has checked them, and when they last changed.
    inputs: RefCell<Inputs>,
    drawn: std::cell::Cell<bool>,
    changed: std::cell::Cell<Instant>,
    /// The widget drawn again alone with the same inputs, at the same size: its frames are timed (the shell's software
    /// renderer reports no frame times of its own).
    shadow: RefCell<Option<Alone>>,
    ui: slint::Weak<Shell>,
}

impl Inner {
    /// The widget's own tree in the shell's, once embedded.
    fn tree(&self) -> Option<i_slint_core::item_tree::ItemRc> {
        let at = self.at.borrow();
        let (parent, index) = at.as_ref()?;
        // `index` is the container's dynamic node: the container is its parent.
        let item = i_slint_core::item_tree::ItemRc::new(parent.upgrade()?, *index).parent_item(i_slint_core::item_tree::ParentItemTraversalMode::StopAtPopups)?;
        let container = item.downcast::<i_slint_core::items::ComponentContainer>()?;
        let sub = container.as_pin_ref().subtree_component().upgrade()?;
        Some(i_slint_core::item_tree::ItemRc::new_root(sub))
    }

    /// Whether what the widget asks now answers the person: the host calling it, or a touch on it.
    fn answering(&self) -> bool {
        self.calling.get() || self.tree().is_some_and(touched)
    }

    /// Has the page take what the widget asked and where its stops are now, after the event that caused it (the page may
    /// be the one calling the widget, in `adjust` or `activate`).
    fn tell(&self) {
        self.restop.set(true);
        if self.pending.replace(true) {
            return;
        }
        let ui = self.ui.clone();
        let pending = self.pending.clone();
        slint::Timer::single_shot(Duration::ZERO, move || {
            pending.set(false);
            if let Some(ui) = ui.upgrade() {
                ui.global::<crate::GridState>().invoke_widget_input();
            }
        });
    }

    /// The limits again after its inputs changed: its elements in the shell's tree, and a frame of its shadow (the
    /// widget alone, given the same inputs, repainting what they changed). Why it broke one.
    fn watch(&self) -> Result<(), String> {
        guard("watch", || {
            let Some(tree) = self.tree() else { return Ok(()) };
            self.drawn.set(true);
            let n = count(tree.clone());
            if n > MOST_ELEMENTS {
                return Err(format!("{n} elements, more than {MOST_ELEMENTS}"));
            }
            if self.shadow.borrow().is_none() {
                let size = tree.geometry().size;
                let scale = self.ui.upgrade().map_or(1., |ui| ui.window().scale_factor());
                *self.shadow.borrow_mut() = Some(Alone::new(&self.ready.definition, self.params, self.feeds, physical((size.width, size.height), scale), scale)?);
            }
            if let Some(shadow) = self.shadow.borrow_mut().as_mut() {
                let (v, t, s, w, d, f, c) = self.inputs.borrow().clone();
                shadow.contract.update(Some(&shadow.instance), &v, &t, &s, &w, &d, f, c);
                #[cfg(test)]
                SHADOW_FRAMES.with(|n| n.set(n.get() + 1));
                shadow.checked_frame()?;
            }
            Ok(())
        })
    }
}

/// A widget drawn on a page: the factory its place in the grid makes it with, its inputs, and what it asked.
pub struct Live {
    pub key: Key,
    pub factory: ComponentFactory,
    inner: Rc<Inner>,
}

impl Live {
    pub fn new(ui: &Shell, ready: Rc<Ready>, params: usize, feeds: usize, palette: Vec<(String, String)>, names: Vec<String>) -> Live {
        let key = ready.key.clone();
        let contract = Contract::new(&ready.definition, params, feeds);
        contract.set_names(&names);
        let stops = RefCell::new(ready.stops.clone());
        let inner = Rc::new(Inner {
            ready,
            params,
            feeds,
            contract,
            palette,
            instance: RefCell::new(None),
            stops,
            restop: Default::default(),
            at: RefCell::new(None),
            events: RefCell::default(),
            pending: Rc::new(std::cell::Cell::new(false)),
            calling: Default::default(),
            inputs: RefCell::new((vec![], vec![], vec![], vec![], vec![], -1, -1)),
            drawn: std::cell::Cell::new(true),
            changed: std::cell::Cell::new(Instant::now()),
            shadow: RefCell::new(None),
            ui: ui.as_weak(),
        });
        let made = Rc::downgrade(&inner);
        let factory = ComponentFactory::new(move |ctx| {
            let inner = made.upgrade()?;
            let ui = inner.ui.upgrade()?;
            let at = (ctx.parent_item_tree.clone(), ctx.parent_item_tree_index);
            let widget = guard("instance", || {
                let widget = inner.ready.definition.create_embedded(ctx).map_err(|e| e.to_string())?;
                inner.contract.bind(&widget, Some((&ui, &inner.palette)));
                // The cursor's stop and the selection's entry as the page last gave them (the page may have fed them before
                // the instance was made).
                let (.., focused, selected) = inner.inputs.borrow().clone();
                for (name, n) in [("focused", focused), ("selected", selected)] {
                    if inner.contract.has(name) {
                        let _ = widget.set_property(name, Value::Number(n as f64));
                    }
                }
                Ok(widget)
            });
            let widget = match widget {
                Ok(w) => w,
                Err(why) => {
                    let key = inner.ready.key.clone();
                    slint::Timer::single_shot(Duration::ZERO, move || refuse(&key, why));
                    return None;
                }
            };
            *inner.at.borrow_mut() = Some(at);
            for name in OUTPUTS {
                if !inner.contract.has(name) {
                    continue;
                }
                let asked = Rc::downgrade(&inner);
                let _ = widget.set_callback(name, move |args| {
                    let Some(inner) = asked.upgrade() else { return Value::Void };
                    let index = |v: Option<&Value>| match v {
                        Some(Value::Number(n)) if n.is_finite() && *n >= 0. => Some(*n as usize),
                        _ => None,
                    };
                    // A widget changes a parameter only in answer to the person: a touch on it or the host's call. A
                    // gesture it began is always let end; a value that is not a number is never sent.
                    let answering = name == "end" || inner.answering();
                    let event = match (name, index(args.first()), args.get(1)) {
                        ("set", Some(i), Some(Value::Number(v))) if v.is_finite() && answering => Some(Event::Set(i, v.clamp(0., 1.))),
                        ("begin", Some(i), _) if answering => Some(Event::Begin(i)),
                        ("end", Some(i), _) => Some(Event::End(i)),
                        ("select", Some(i), _) if answering => Some(Event::Select(i)),
                        ("choose", Some(i), _) if answering => Some(Event::Choose(i)),
                        _ => None,
                    };
                    if let Some(e) = event {
                        inner.events.borrow_mut().push(e);
                        inner.tell();
                    }
                    Value::Void
                });
            }
            *inner.instance.borrow_mut() = Some(widget.clone_strong());
            inner.tell(); // its stops at the values it was made with
            Some(widget)
        });
        RUNTIME.with(|r| r.borrow_mut().watched.push(Rc::downgrade(&inner)));
        WATCHER.with(|t| {
            if !t.running() {
                t.start(slint::TimerMode::Repeated, WATCH, watch_tick);
            }
        });
        Live { key, factory, inner }
    }

    /// The inputs now: each bound parameter's value (0 to 1), text, step count and waiting control (-1 none), each
    /// feed's numbers, the stop the cursor is on (-1 none) and the entry of the selection it shares (from 0; -1 none).
    #[allow(clippy::too_many_arguments)]
    pub fn update(&self, values: &[f64], texts: &[String], steps: &[i32], waiting: &[f64], data: &[Numbers], focused: i32, selected: i32) {
        {
            let cur = self.inner.inputs.borrow();
            if cur.0.as_slice() == values
                && cur.1.as_slice() == texts
                && cur.2.as_slice() == steps
                && cur.3.as_slice() == waiting
                && cur.4.as_slice() == data
                && cur.5 == focused
                && cur.6 == selected
            {
                return;
            }
        }
        *self.inner.inputs.borrow_mut() = (values.to_vec(), texts.to_vec(), steps.to_vec(), waiting.to_vec(), data.to_vec(), focused, selected);
        self.inner.drawn.set(false);
        self.inner.restop.set(true);
        self.inner.changed.set(Instant::now());
        let instance = self.inner.instance.borrow().as_ref().map(|i| i.clone_strong());
        let done = guard("update", || {
            self.inner.contract.update(instance.as_ref(), values, texts, steps, waiting, data, focused, selected);
            Ok(())
        });
        if let Err(why) = done {
            refuse(&self.key, why);
        }
    }

    /// The widget's stops now.
    pub fn stops(&self) -> Vec<Stop> {
        self.inner.stops.borrow().clone()
    }

    /// Marks the widget's stops to be read again (for example after its placed size changed).
    pub fn mark_restop(&self) {
        #[cfg(test)]
        RESTOP_MARKS.with(|n| n.set(n.get() + 1));
        self.inner.restop.set(true);
        self.inner.shadow.borrow_mut().take();
        let inner = Rc::downgrade(&self.inner);
        slint::Timer::single_shot(Duration::ZERO, move || {
            if let Some(inner) = inner.upgrade() {
                inner.tell();
            }
        });
    }

    /// Reads the stops again after its inputs changed or it asked something (they may move with the values): whether
    /// they changed. Stops it may not have leave the last ones it might, so the cursor always has its stop.
    pub fn restop(&self) -> bool {
        let Some(instance) = self.inner.instance.borrow().as_ref().map(|i| i.clone_strong()) else { return false };
        if !self.inner.restop.replace(false) || !self.inner.contract.has("stops") {
            return false;
        }
        match guard("stops", || Ok(stops(&instance, self.inner.params))) {
            Ok(Ok(now)) => {
                let changed = *self.inner.stops.borrow() != now;
                *self.inner.stops.borrow_mut() = now;
                changed
            }
            Ok(Err(_)) => false,
            Err(why) => {
                refuse(&self.key, why);
                false
            }
        }
    }

    /// Whether it is drawn with the layout's `palette`.
    pub fn has_palette(&self, palette: &[(String, String)]) -> bool {
        self.inner.palette == palette
    }

    /// A knob turned `delta` on an `adjust` stop: the widget decides.
    pub fn adjust(&self, stop: usize, delta: i32) {
        self.call(CALLED[0], &[Value::Number(stop as f64), Value::Number(delta as f64)]);
    }

    /// A press on a stop.
    pub fn activate(&self, stop: usize) {
        self.call(CALLED[1], &[Value::Number(stop as f64)]);
    }

    fn call(&self, name: &str, args: &[Value]) {
        let instance = self.inner.instance.borrow().as_ref().map(|i| i.clone_strong());
        if let (true, Some(instance)) = (self.inner.contract.has(name), instance) {
            self.inner.calling.set(true);
            let done = guard(name, || instance.invoke(name, args).map(|_| ()).map_err(|e| e.to_string()));
            self.inner.calling.set(false);
            if let Err(why) = done {
                refuse(&self.key, why);
            }
        }
    }

    /// What the widget asked since the last time.
    pub fn take(&self) -> Vec<Event> {
        std::mem::take(&mut self.inner.events.borrow_mut())
    }

    #[cfg(test)]
    pub fn instance(&self) -> Option<ComponentInstance> {
        self.inner.instance.borrow().as_ref().map(|i| i.clone_strong())
    }
}

/// The widgets' runtime and timers let go, for a UI thread that ends (`shell::stop`) and for the tests.
#[cfg(any(test, feature = "embed"))]
pub fn reset() {
    RUNTIME.with(|r| *r.borrow_mut() = Runtime::default());
    TIMER.with(|t| t.stop());
    WATCHER.with(|t| t.stop());
}

#[cfg(test)]
pub fn cached() -> Vec<Key> {
    RUNTIME.with(|r| r.borrow().cache.iter().map(|(k, _)| k.clone()).collect())
}

#[cfg(any(test, feature = "widget-probe"))]
/// A widget shown in the shell's slot: its bound values, which the host changes, and the instance while it is shown.
pub struct Shown {
    pub values: Rc<VecModel<Value>>,
    #[cfg_attr(not(test), allow(dead_code))] // the tests ask whether the slot made one
    pub instance: Rc<RefCell<Option<ComponentInstance>>>,
}

#[cfg(any(test, feature = "widget-probe"))]
/// Shows `definition` in the shell's slot at `place` (1 Part Edit's pane, 2 the whole page), with `count` values.
pub fn show(ui: &Shell, definition: ComponentDefinition, place: i32, count: usize) -> Shown {
    let values = Rc::new(VecModel::from(vec![Value::Number(0.5); count]));
    let instance = Rc::new(RefCell::new(None));
    let (model, made) = (values.clone(), instance.clone());
    let factory = ComponentFactory::new(move |ctx| {
        let t = Instant::now();
        let widget = definition.create_embedded(ctx).map_err(|e| eprintln!("widget-probe: no instance: {e}")).ok()?;
        let _ = widget.set_property("values", Value::Model(ModelRc::from(model.clone() as Rc<dyn Model<Data = Value>>)));
        let texts: Vec<Value> = ["12 ms", "340 ms", "-6.0 dB", "1.2 s"].iter().map(|t| Value::String((*t).into())).collect();
        let _ = widget.set_property("texts", Value::Model(ModelRc::new(VecModel::from(texts))));
        let _ = widget.set_property("focused", Value::Number(1.));
        eprintln!("widget-probe: instance ms={:.3}", ms(t.elapsed()));
        *made.borrow_mut() = Some(widget.clone_strong());
        Some(widget)
    });
    let probe = ui.global::<WidgetProbe>();
    probe.set_place(0); // a new factory in a slot that stays would not be asked for an instance
    probe.set_factory(factory);
    probe.set_place(place);
    Shown { values, instance }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.
}

#[cfg(any(test, feature = "widget-probe"))]
/// The resident size in KiB, from /proc on Linux and proc_pid_rusage on macOS (0 elsewhere): a measurement only.
fn resident_kib() -> u64 {
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        return status.lines().find_map(|l| l.strip_prefix("VmRSS:")).and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok()).unwrap_or(0);
    }
    #[cfg(target_os = "macos")]
    {
        let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
        if unsafe { libc::proc_pid_rusage(std::process::id() as i32, libc::RUSAGE_INFO_V2, &mut info as *mut _ as *mut libc::rusage_info_t) } == 0 {
            return info.ri_resident_size / 1024;
        }
    }
    0
}

#[cfg(any(test, feature = "widget-probe"))]
/// A widget of at least `bytes` of source: rows of a rectangle, a path and a text, each bound to a value.
pub fn stress(bytes: usize) -> String {
    let mut s = String::from("import { OscairnWidget, Theme } from \"@oscairn/widget-1.slint\";\nexport component Stress inherits OscairnWidget {\n    in property <[float]> values;\n");
    let mut i = 0;
    while s.len() < bytes {
        let (x, y) = (i % 16, (i / 16) % 16);
        s += &format!(
            "    Rectangle {{ x: parent.width * {x} / 16; y: parent.height * {y} / 16; width: parent.width / 16; height: parent.height / 16; border-width: 1px; border-color: Theme.muted;\n        \
             Rectangle {{ y: parent.height * (1 - root.values[{v}]); height: parent.height * root.values[{v}]; background: Theme.accent.with-alpha(0.3); }}\n        \
             Path {{ stroke: Theme.accent; stroke-width: 1px; viewbox-width: 100; viewbox-height: 100; MoveTo {{ x: 0; y: 100; }} LineTo {{ x: 50; y: 100 - root.values[{v}] * 100; }} LineTo {{ x: 100; y: 100; }} }}\n        \
             Text {{ text: \"{i}\"; color: Theme.ink; font-size: Theme.small; }}\n    }}\n",
            v = i % 4
        );
        i += 1;
    }
    s + "}\n"
}

#[cfg(any(test, feature = "widget-probe"))]
/// A widget whose repeater makes `n` rectangles.
pub fn repeater(n: usize) -> String {
    format!(
        "import {{ OscairnWidget, Theme }} from \"@oscairn/widget-1.slint\";\nexport component Many inherits OscairnWidget {{\n    \
         for i in {n}: Rectangle {{ x: mod(i, 100) * parent.width / 100; y: floor(i / 100) * 2px; width: 2px; height: 2px; background: Theme.accent; }}\n}}\n"
    )
}

#[cfg(feature = "widget-probe")]
/// The set asked for: the environment's, else the config folder's `widget-probe` file.
pub fn asked() -> Option<String> {
    std::env::var("OSCAIRN_WIDGET_PROBE")
        .ok()
        .or_else(|| std::fs::read_to_string(crate::settings::config_dir()?.join("widget-probe")).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[cfg(any(test, feature = "widget-probe"))]
fn timed(source: &str) -> (Result<ComponentDefinition, String>, f64) {
    let t = Instant::now();
    let d = compile(source, None);
    (d, ms(t.elapsed()))
}

#[cfg(any(test, feature = "widget-probe"))]
fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

#[cfg(feature = "widget-probe")]
/// The probe's steps, each run after the one before ends, on the UI thread (the compiler's definitions cannot leave it).
pub fn probe(ui: &Shell, set: &str) -> slint::Timer {
    eprintln!("widget-probe: set {set}, resident KiB before any widget={}", resident_kib());
    // "play" (#734): the Play screen, once the shell has started, for the same frame statistics there.
    if set == "play" {
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::SingleShot, Duration::from_secs(3), || crate::shell::goto(crate::shell::Screen::Play));
        return timer;
    }
    // "edit:<plugin id>[#<page>]" (#734): no probe widgets; once the shell has its graph, Part Edit opens on that plugin's
    // page (the first, or page <page> from 0), and is opened again if it is left, so a script measures it unattended.
    if let Some(what) = set.strip_prefix("edit:") {
        let (plugin, page) = what.split_once('#').map_or((what.to_string(), None), |(p, n)| (p.to_string(), n.parse().ok()));
        // The page is chosen once, a tick after the plugin's page opened (its pages are known by then).
        let (open, paged) = (Rc::new(std::cell::Cell::new(None)), Rc::new(std::cell::Cell::new(false)));
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::Repeated, Duration::from_secs(1), move || {
            let page = page.filter(|_| open.get().is_some() && !paged.get());
            let now = crate::shell::probe_edit(&plugin, page);
            if now.is_some() && now != open.get() {
                eprintln!("widget-probe: edit opened, node {}", now.unwrap_or_default());
            }
            paged.set(now.is_some() && (paged.get() || page.is_some()));
            open.set(now);
        });
        return timer;
    }
    let ui = ui.as_weak();
    let step = Rc::new(std::cell::Cell::new(0usize));
    type State = (Vec<ComponentDefinition>, Option<Shown>, Instant);
    let state: Rc<RefCell<State>> = Rc::new(RefCell::new((Vec::new(), None, Instant::now())));
    let timer = slint::Timer::default();
    // One step per tick; a draw step keeps ticking until its burst is done.
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(33), move || {
        let Some(ui) = ui.upgrade() else { return };
        let mut s = state.borrow_mut();
        let n = step.get();
        // Steps: 0 wait for the shell to settle; 1 compiles; 2-7 draw bursts (pane, page; sample then stress); 8+ repeaters.
        let draws: [(&str, i32); 4] = [("adsr", 1), ("adsr", 2), ("stress", 1), ("stress", 2)];
        let repeats = [100usize, 1_000, 10_000]; // 2.6 KiB each on the Mac: no more on the unit
        match n {
            0 => {
                if s.2.elapsed() < Duration::from_secs(10) {
                    return;
                }
                eprintln!("widget-probe: resident KiB after the shell settled={}", resident_kib());
            }
            1 => {
                let (first, cold) = timed(ADSR);
                let first = first.unwrap_or_else(|e| panic!("the sample widget: {e}"));
                eprintln!("widget-probe: sample {} bytes compile cold ms={cold:.2}, resident KiB={}", ADSR.len(), resident_kib());
                let warm: Vec<f64> = (0..30).map(|_| timed(ADSR).1).collect();
                eprintln!("widget-probe: sample compile warm ms median={:.2} min={:.2} max={:.2}", median(warm.clone()), warm.iter().cloned().fold(f64::MAX, f64::min), warm.iter().cloned().fold(0., f64::max));
                s.0.push(first);
                // 32 cached: distinct sources, as 32 plugins' widgets would be.
                for i in 1..32 {
                    s.0.push(compile(&ADSR.replace("Adsr inherits", &format!("Adsr{i} inherits")), None).unwrap());
                }
                eprintln!("widget-probe: 32 sample definitions cached, resident KiB={}", resident_kib());
                let big = stress(64 * 1024);
                let (d, cold) = timed(&big);
                let d = d.unwrap_or_else(|e| panic!("the stress widget: {e}"));
                let warm: Vec<f64> = (0..5).map(|_| timed(&big).1).collect();
                eprintln!("widget-probe: stress {} bytes compile first ms={cold:.2} warm median ms={:.2}, resident KiB={}", big.len(), median(warm), resident_kib());
                s.0.push(d);
            }
            2..=9 => {
                // Even steps show a widget and animate it for 5 s; odd steps leave 3 s still, so the frame statistics end a burst.
                let (name, place) = draws[(n - 2) / 2];
                if n.is_multiple_of(2) {
                    if s.1.is_none() {
                        let definition = if name == "adsr" { s.0[0].clone() } else { s.0[32].clone() };
                        eprintln!("widget-probe: draw {name} at {} start", if place == 1 { "pane" } else { "page" });
                        s.1 = Some(show(&ui, definition, place, 4));
                        s.2 = Instant::now();
                    }
                    let t = s.2.elapsed().as_secs_f32();
                    if t < 5. {
                        let shown = s.1.as_ref().unwrap();
                        for i in 0..4 {
                            shown.values.set_row_data(i, Value::Number((0.5 + 0.45 * (t * 2. + i as f32).sin()) as f64));
                        }
                        return;
                    }
                    eprintln!("widget-probe: draw {name} at {} end", if place == 1 { "pane" } else { "page" });
                    s.2 = Instant::now();
                } else {
                    if s.2.elapsed() < Duration::from_secs(3) {
                        return;
                    }
                    s.1 = None;
                    ui.global::<WidgetProbe>().set_place(0);
                }
            }
            _ if n - 10 < repeats.len() * 2 => {
                let r = repeats[(n - 10) / 2];
                if n.is_multiple_of(2) {
                    let before = resident_kib();
                    let (d, c) = timed(&repeater(r));
                    match d {
                        Ok(d) => {
                            eprintln!("widget-probe: repeater {r} compile ms={c:.2}");
                            s.1 = Some(show(&ui, d, 2, 0));
                            s.2 = Instant::now();
                            eprintln!("widget-probe: repeater {r} shown, resident KiB before={before}");
                        }
                        Err(e) => eprintln!("widget-probe: repeater {r} refused: {e}"),
                    }
                } else {
                    if s.2.elapsed() < Duration::from_secs(3) {
                        return;
                    }
                    eprintln!("widget-probe: repeater {r} resident KiB after its frames={}", resident_kib());
                    s.1 = None;
                    ui.global::<WidgetProbe>().set_place(0);
                }
            }
            _ => {
                if n == 10 + repeats.len() * 2 {
                    s.0.clear();
                    eprintln!("widget-probe: done; definitions dropped, resident KiB={}", resident_kib());
                }
                step.set(n + 1);
                return;
            }
        }
        step.set(n + 1);
    });
    timer
}

/// What the install check said of each installed widget, by `verdict_key`: "" when it passed, else why it is its
/// fallback. Kept in the data folder's `widget-checks.json`, so each widget is checked once for its plugin version,
/// file and this host's build (a new host checks again). The check's thread writes it and the UI thread reads it.
static VERDICTS: std::sync::Mutex<Option<HashMap<String, String>>> = std::sync::Mutex::new(None);
const VERDICTS_FILE: &str = "widget-checks.json";

thread_local! {
    /// An install finished: the shell checks the installed widgets (`take_installed`).
    static INSTALLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn verdict_key(k: &Key) -> String {
    format!("{}\t{}\t{}\t{}\t{:016x}\t{}\t{}\t{}", k.plugin, k.version, k.file, k.component, k.digest, k.build.0, k.build.1, k.vocabulary as u8)
}

/// The verdicts, read from the data folder the first time.
fn verdicts<T>(f: impl FnOnce(&mut HashMap<String, String>) -> T) -> T {
    let mut held = VERDICTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let map = held.get_or_insert_with(|| {
        crate::settings::data_dir().and_then(|d| std::fs::read(d.join(VERDICTS_FILE)).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    });
    f(map)
}

/// Why the install check refused this widget, if it did.
fn refused_at_install(key: &Key) -> Option<String> {
    verdicts(|v| v.get(&verdict_key(key)).filter(|why| !why.is_empty()).cloned())
}

/// The install check's program where it is not this one: in a DAW this program is the DAW, so the plugin's editor names
/// the checker that ships beside it, or none (embed.rs).
static CHECKER: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();

/// Names the install check's program for the process, once; none: no widget is checked, so each shows its fallback.
#[cfg(any(feature = "embed", test))]
pub fn set_checker(program: Option<PathBuf>) {
    let _ = CHECKER.set(program);
}

/// The install check's program: OSCAIRN_WIDGET_CHECK, else the one `set_checker` named, else this program.
pub fn checker() -> Option<PathBuf> {
    std::env::var_os("OSCAIRN_WIDGET_CHECK").map(PathBuf::from).or_else(|| CHECKER.get().map_or_else(|| std::env::current_exe().ok(), Clone::clone))
}

/// A package was installed (the Library's and Settings' installs call this): the shell checks the widgets it brought.
pub fn installed() {
    INSTALLED.with(|i| i.set(true));
}

/// Whether an install asked for a check since the last time.
pub fn take_installed() -> bool {
    INSTALLED.with(|i| i.replace(false))
}

/// The key `look` makes for a widget file, from its folder (`Layouts/[<id>/]widgets/`).
fn key_in(plugin: &str, version: &str, folder: &Path, file: &str, component: &str) -> Option<Key> {
    use std::hash::{Hash, Hasher};
    let folder = folder.canonicalize().ok()?;
    let text = confined(&folder, &folder.join(file)).and_then(|p| read_limited(&p)).ok()?;
    let mut h = std::hash::DefaultHasher::new();
    text.hash(&mut h);
    Some(Key { plugin: plugin.into(), version: version.into(), file: file.into(), digest: h.finish(), component: component.into(), build: BUILD, vocabulary: false })
}

/// Checks the widgets of the plugins in the store (`<data>/Plugins/<format>/<id>@<version>/<platform>/`) that are not
/// checked yet: each layout with a widget by `program --check-widgets` (this program) in a child process, 5 s a widget
/// file, at most 256 MiB of memory, its stderr kept for the reason when it ends otherwise. Off the UI thread: it
/// blocks. The verdicts are kept (`widget-checks.json`), and a refused widget is its fallback from then on, never
/// compiled in the shell. Returns what was refused now, one line each ("<plugin> <version>: <source>: <why>"), and every
/// widget that has passed, for `precompile`.
pub fn check_installed(data: &Path, program: &Path) -> (Vec<String>, Vec<Passed>) {
    let (mut refused, mut passes) = (vec![], vec![]);
    let mut changed = false;
    for format in ["clap", "lv2"] {
        let Ok(plugins) = std::fs::read_dir(data.join("Plugins").join(format)) else { continue };
        let mut plugins: Vec<PathBuf> = plugins.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        plugins.sort();
        for store in plugins {
            let name = store.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let Some((id, version)) = name.rsplit_once('@').filter(|_| !name.starts_with('.')) else { continue };
            // Its builds: each platform's folder, and what is in it (a bundle the build is), whose Layouts/ hold the files.
            let mut folders: Vec<PathBuf> = vec![];
            let platforms = std::fs::read_dir(&store).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir());
            for platform in platforms {
                let inner = std::fs::read_dir(&platform).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir());
                for build in std::iter::once(platform.clone()).chain(inner) {
                    let folder = oscairn_layout::folder(&build, id);
                    if folders.contains(&folder) {
                        continue;
                    }
                    for layout in oscairn_layout::files(&build, id).into_iter().take(crate::plugin_layout::MOST_LAYOUTS) {
                        let (more, now, passed) = check_layout_installed(id, version, &folder, &layout, program);
                        changed |= now;
                        refused.extend(more);
                        passes.extend(passed);
                    }
                    folders.push(folder);
                }
            }
        }
    }
    if changed {
        let text = verdicts(|v| serde_json::to_vec_pretty(v).unwrap_or_default());
        let (file, part) = (data.join(VERDICTS_FILE), part_file(data));
        if std::fs::write(&part, text).and_then(|_| std::fs::rename(&part, &file)).is_err() {
            let _ = std::fs::remove_file(&part);
        }
    }
    (refused, passes)
}

/// A temporary file for the verdicts of its own: checks on two UI threads, or in two programs, never write the same one.
fn part_file(data: &Path) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    data.join(format!(".{VERDICTS_FILE}.{}.{n}.part", std::process::id()))
}

/// One layout file's widgets checked, unless each has its verdict: what was refused, whether a verdict was added, and
/// the widgets that have passed.
fn check_layout_installed(id: &str, version: &str, folder: &Path, layout: &Path, program: &Path) -> (Vec<String>, bool, Vec<Passed>) {
    // A file with a key twice is refused by the layout check, so the shell never draws it: nothing to check.
    let Some(doc) = crate::plugin_layout::read(layout).filter(|b| oscairn_layout::key_twice(b).is_none()).and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()) else { return (vec![], false, vec![]) };
    let mut found = vec![];
    find_widgets(&doc, String::new(), &mut found);
    let widgets: Vec<(String, String, String, Option<Key>)> = found
        .iter()
        .map(|(path, w)| {
            let text = |k: &str| w.get(k).and_then(serde_json::Value::as_str).unwrap_or_default().to_string();
            let (source, component) = (text("source"), text("component"));
            let key = source.strip_prefix("widgets/").and_then(|file| key_in(id, version, &folder.join(oscairn_layout::WIDGETS), file, &component));
            (path.clone(), source, component, key)
        })
        .collect();
    let widgets_folder = folder.join(oscairn_layout::WIDGETS).canonicalize().unwrap_or_else(|_| folder.join(oscairn_layout::WIDGETS));
    let passes = |widgets: &[(String, String, String, Option<Key>)]| -> Vec<Passed> {
        widgets
            .iter()
            .zip(&found)
            .filter_map(|((.., key), (_, w))| {
                let key = key.clone().filter(|k| verdicts(|v| v.get(&verdict_key(k)).is_some_and(String::is_empty)))?;
                let params = w.get("parameters").and_then(serde_json::Value::as_array).map_or(0, Vec::len).min(oscairn_layout::WIDGET_PARAMS);
                Some(Passed { key, folder: widgets_folder.clone(), size: check_size(&doc, w), params, feeds: feeds_of(w), choices: choices_of(&doc, w) })
            })
            .collect()
    };
    if widgets.iter().all(|(.., key)| key.as_ref().is_none_or(|k| verdicts(|v| v.contains_key(&verdict_key(k))))) {
        return (vec![], false, passes(&widgets));
    }
    let files = std::fs::read_dir(folder.join(oscairn_layout::WIDGETS)).into_iter().flatten().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "slint")).count();
    let limit = Duration::from_secs(5 * files.clamp(1, MOST_FILES) as u64);
    let (lines, ended) = run_check(program, layout, limit);
    let name = layout.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let mut refused = vec![];
    for (path, source, component, key) in &widgets {
        let at = format!("widget {name}{path} {source} ({component})");
        let why = match lines.iter().find(|l| l.starts_with(&format!("FAIL: {at}: "))) {
            Some(l) => l[format!("FAIL: {at}: ").len()..].to_string(),
            None if lines.iter().any(|l| l.starts_with(&format!("ok: {at} ")) || l.starts_with(&format!("warning: {at}"))) => String::new(),
            None => ended.clone().unwrap_or_else(|| "the widget check said nothing of it".into()),
        };
        if !why.is_empty() {
            refused.push(format!("{id} {version}: {source}: {why}"));
        }
        if let Some(key) = key {
            verdicts(|v| {
                let k = verdict_key(key);
                if v.get(&k).is_none_or(String::is_empty) || !why.is_empty() {
                    v.insert(k, why);
                }
            });
        }
    }
    (refused, true, passes(&widgets))
}

/// `program --check-widgets layout` in a child process within `limit`: its lines, and why it ended otherwise than with
/// its answer (a timeout, a signal, a status other than 0 or 1), with its stderr's end.
fn run_check(program: &Path, layout: &Path, limit: Duration) -> (Vec<String>, Option<String>) {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut command = Command::new(program);
    command.arg("--check-widgets").arg(layout).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(target_os = "linux")]
    unsafe {
        use std::os::unix::process::CommandExt;
        command.pre_exec(|| {
            let most = libc::rlimit { rlim_cur: CHECK_MEMORY, rlim_max: CHECK_MEMORY };
            libc::setrlimit(libc::RLIMIT_DATA, &most);
            Ok(())
        });
    }
    let mut child = match crate::apps::spawn(&mut command) {
        Ok(c) => c,
        Err(e) => return (vec![], Some(format!("the widget check could not start: {e}"))),
    };
    // Both pipes read as the child writes, so neither fills and stops it; at most 1 MiB of each kept.
    let reader = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut text = vec![];
            if let Some(p) = pipe {
                let _ = p.take(1 << 20).read_to_end(&mut text);
            }
            String::from_utf8_lossy(&text).into_owned()
        })
    };
    let out = reader(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let err = reader(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let start = Instant::now();
    // Its memory read each tick and the child killed past the limit: RLIMIT_DATA holds on Linux only (on Windows the child
    // limits itself, `limit_memory`), so on macOS this is the limit (its footprint; its resident set on Linux), as the apps host watches an app's.
    let mut big;
    let status = loop {
        #[cfg(unix)]
        {
            big = crate::apps::host::footprint(child.id()) > CHECK_MEMORY;
        }
        #[cfg(not(unix))]
        {
            big = false;
        }
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if start.elapsed() < limit && !big => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let (said, errors) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
    let lines: Vec<String> = said.lines().map(str::to_string).collect();
    let tail: String = errors.chars().rev().take(300).collect::<Vec<_>>().into_iter().rev().collect();
    let ended = match status {
        None if big => Some(format!("the widget check used more than {} MiB", CHECK_MEMORY >> 20)),
        None => Some(format!("the widget check took longer than {} s", limit.as_secs())),
        // 1 is its answer only with a refusal in it (a child stopped by RLIMIT_DATA may end with 1 too).
        Some(s) if s.code() == Some(0) || (s.code() == Some(1) && lines.iter().any(|l| l.starts_with("FAIL: "))) => None,
        Some(s) => Some(format!("the widget check ended abnormally ({s}): {}", tail.trim())),
    };
    (lines, ended)
}

/// The most memory the widget check's child process may use (RFC 0051, Security).
const CHECK_MEMORY: u64 = 256 << 20;
/// Holds this process to `CHECK_MEMORY` from now on. On Windows a parent has no limit to give a child as it starts, so the
/// check puts itself in a job that has one: an allocation past it fails, which ends the check as a crash does.
#[cfg(windows)]
pub fn limit_memory() -> std::io::Result<()> {
    use windows_sys::Win32::System::JobObjects::*;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION { ProcessMemoryLimit: CHECK_MEMORY as usize, ..Default::default() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
    // SAFETY: a job of our own, given its limits by their size; its handle is kept open until the process ends.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null()
            || SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size_of_val(&limits) as u32) == 0
            || AssignProcessToJobObject(job, GetCurrentProcess()) == 0
        {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// The most widget files a plugin's layout folder holds (RFC 0051, Security).
pub const MOST_FILES: usize = 32;
/// The most bytes of images (every file in `widgets/` that is not a `.slint` file) a plugin's layout folder holds.
pub const MOST_IMAGES: u64 = 2 * 1024 * 1024;
/// The screen the check tries a widget on: its `place`'s share of the FANTOM's page, at scale 1.
const CHECK_SCREEN: (f64, f64) = (1280., 720.);

/// A platform with no display, for the check: a widget's trial draws into a buffer of its own.
struct Checking;

impl slint::platform::Platform for Checking {
    fn create_window_adapter(&self) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        Ok(slint::platform::software_renderer::MinimalSoftwareWindow::new(slint::platform::software_renderer::RepaintBufferType::ReusedBuffer))
    }
}

/// The widget check (RFC 0051 step 5, #625): `oscairn-ui --check-widgets LAYOUT`, which `oscairn-plugin-check` runs in a
/// child process with a timeout and a memory limit, its stderr kept. Every `widget` element of the layout file is
/// compiled, audited and tried as the runtime does before drawing it (`compile_widget`, `trial`: the same loader and
/// limits), and the layout folder's `widgets/` is held to its limits. One line for each finding, `ok: `, `FAIL: ` or
/// `warning: `, and whether nothing failed. shortcut: the frame time is this computer's, not the device's.
pub fn check_layout(layout: &Path) -> (bool, Vec<String>) {
    let _ = slint::platform::set_platform(Box::new(Checking)); // the tests have set theirs
    let mut lines = vec![];
    let name = layout.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    // A key given twice is refused, as the layout check refuses it: serde_json takes the last, the shell the first.
    let read = crate::plugin_layout::read(layout).ok_or_else(|| format!("unreadable, or more than {} bytes", crate::plugin_layout::MOST_LAYOUT_BYTES)).and_then(|b| match oscairn_layout::key_twice(&b) {
        Some(twice) => Err(twice),
        None => Ok(b),
    });
    let doc: serde_json::Value = match read.and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string())) {
        Ok(d) => d,
        Err(e) => return (false, vec![format!("FAIL: widgets of {name}: the layout cannot be read: {e}")]),
    };
    let mut found = vec![];
    find_widgets(&doc, String::new(), &mut found);
    if found.is_empty() {
        return (true, lines);
    }
    let folder = layout.parent().unwrap_or(Path::new(".")).join(oscairn_layout::WIDGETS);
    lines.extend(folder_limits(&folder));
    // The first text a process draws loads its fonts (tens of milliseconds): drawn once before any widget is timed, as
    // the shell has long done before it tries one.
    let warm = "export component Warm inherits Window { Text { text: \"Warm 0123\"; } }";
    if let Ok(d) = definition(block_on(compiler(None, Default::default()).build_from_source(warm.into(), PathBuf::from("warm.slint"))), None) {
        if let Ok(mut alone) = Alone::new(&d, 0, 0, (64, 32), 1.) {
            alone.frame();
        }
    }
    let mut left = Duration::from_secs(1);
    type CheckKey = (String, String, usize, (u32, u32), usize, usize);
    type CheckResult = Result<(Vec<Stop>, Option<usize>, Vec<(String, String)>), String>;
    let mut checked: HashMap<CheckKey, CheckResult> = HashMap::new();
    for (path, w) in found {
        let text = |k: &str| w.get(k).and_then(serde_json::Value::as_str).unwrap_or_default();
        let (source, component) = (text("source"), text("component"));
        let at = format!("widget {name}{path} {source} ({component})");
        let api = w.get("api").and_then(serde_json::Value::as_u64).unwrap_or(0);
        if !API.contains(&(api as u32)) || api > u64::from(u32::MAX) {
            lines.push(format!("warning: {at}: widget API version {api} is not one this host draws ({}): its fallback is drawn", API.start()));
            continue;
        }
        let Some(file) = source.strip_prefix("widgets/").filter(|_| oscairn_layout::widget_file(Path::new(""), source).is_some()) else {
            lines.push(format!("FAIL: {at}: not a file under its layout folder's widgets/"));
            continue;
        };
        let params = w.get("parameters").and_then(serde_json::Value::as_array).map_or(0, Vec::len);
        if params > oscairn_layout::WIDGET_PARAMS {
            lines.push(format!("FAIL: {at}: binds {params} parameters, more than {}", oscairn_layout::WIDGET_PARAMS));
            continue;
        }
        let size = check_size(&doc, w);
        let feeds = feeds_of(w);
        let choices = choices_of(&doc, w);
        let ck = (file.to_string(), component.to_string(), params, size, feeds, choices);
        let outcome = checked.entry(ck).or_insert_with(|| {
            let key = Key { plugin: String::new(), version: String::new(), file: file.into(), digest: 0, component: component.into(), build: BUILD, vocabulary: false };
            let job = Job { page: None, key, folder: folder.clone(), size, scale: 1., params, feeds, choices };
            compile_widget_for(&folder, file, component, params).and_then(|(d, served)| {
                let root = d.root_component().root_element.clone();
                let listed = root.borrow().binding("stops").and_then(|b| place(&*b, &served));
                let own = element_place(&root, &served).unwrap_or_default();
                let stops = guard("trial", || trial(&d, &job, true)).map_err(|why| format!("{}{why}", listed.filter(|_| why.starts_with("stop ")).unwrap_or(own)))?;
                let whole = guard("trial", || repaints_whole(&d, &job, &mut left))?;
                Ok((stops, whole, fixed_colors(&served)))
            })
        });
        match outcome {
            Err(why) => lines.push(format!("FAIL: {at}: {why}")),
            Ok((stops, whole, colors)) => {
                lines.push(format!("ok: {at} compiles and draws within the limits at {}x{}, {} focus stops", size.0, size.1, stops.len()));
                if params > stops.len() {
                    lines.push(format!("warning: {at} binds {params} parameters and has {} focus stops: the rest are reached only on the generated editor", stops.len()));
                }
                if let Some(i) = whole {
                    lines.push(format!("warning: {at}: a change of bound parameter {i} repaints the whole widget, which is slow on a device: bound each shape to the part it draws"));
                }
                if !colors.is_empty() {
                    let all: Vec<String> = colors.iter().map(|(place, color)| format!("{place}{color}")).collect();
                    lines.push(format!("warning: {at}: colors that follow no theme (Theme's do): {}", all.join(", ")));
                }
            }
        }
    }
    // A finding is one line: a line break in a name the package gives (a file, a component) never starts another.
    for l in &mut lines {
        *l = l.replace(char::is_control, " ");
    }
    (!lines.iter().any(|l| l.starts_with("FAIL: ")), lines)
}

/// The feeds a widget names (`data`).
fn feeds_of(w: &serde_json::Value) -> usize {
    w.get("data").and_then(serde_json::Value::as_array).map_or(0, Vec::len)
}

/// The entries of the selection (or rows of the table) a widget shares, as its layout gives them, at most
/// `SELECTIONS` (0: none). An id is its page's: the most any page of the file gives it is tried.
fn choices_of(doc: &serde_json::Value, w: &serde_json::Value) -> usize {
    fn most(v: &serde_json::Value, id: &str) -> u64 {
        match v {
            serde_json::Value::Object(m) => {
                let own = match (m.get("element").and_then(serde_json::Value::as_str), m.get("id").and_then(serde_json::Value::as_str)) {
                    (Some("selection"), Some(i)) if i == id => m.get("count").and_then(serde_json::Value::as_u64).unwrap_or(0),
                    (Some("table"), Some(i)) if i == id => m.get("rows").and_then(serde_json::Value::as_u64).unwrap_or(0),
                    _ => 0,
                };
                m.values().map(|x| most(x, id)).fold(own, u64::max)
            }
            serde_json::Value::Array(a) => a.iter().map(|x| most(x, id)).max().unwrap_or(0),
            _ => 0,
        }
    }
    w.get("selection").and_then(serde_json::Value::as_str).map_or(0, |id| most(doc, id).min(oscairn_layout::SELECTIONS as u64) as usize)
}

/// The size the check tries a widget at: its `place`'s share of `CHECK_SCREEN`, in the layout's grid.
fn check_size(doc: &serde_json::Value, w: &serde_json::Value) -> (u32, u32) {
    let grid = |k: &str, default: f64| doc.pointer(&format!("/screen/grid/{k}")).and_then(serde_json::Value::as_f64).filter(|n| *n >= 1.).unwrap_or(default);
    let (columns, rows) = (grid("columns", 12.), grid("rows", 8.));
    let place = |k: &str, whole: f64| w.pointer(&format!("/place/{k}")).and_then(serde_json::Value::as_f64).unwrap_or(whole).clamp(1., whole);
    (((CHECK_SCREEN.0 * place("w", columns) / columns).round() as u32).max(1), ((CHECK_SCREEN.1 * place("h", rows) / rows).round() as u32).max(1))
}

/// Every `widget` element under `v`, with its JSON path.
fn find_widgets<'a>(v: &'a serde_json::Value, path: String, out: &mut Vec<(String, &'a serde_json::Value)>) {
    match v {
        serde_json::Value::Object(m) if m.get("element").and_then(serde_json::Value::as_str) == Some("widget") => out.push((path, v)),
        serde_json::Value::Object(m) => m.iter().for_each(|(k, x)| find_widgets(x, format!("{path}/{k}"), out)),
        serde_json::Value::Array(a) => a.iter().enumerate().for_each(|(i, x)| find_widgets(x, format!("{path}/{i}"), out)),
        _ => {}
    }
}

/// A layout folder's `widgets/` within its limits: at most `MOST_FILES` widget files of at most `MOST_BYTES` each, at
/// most `MOST_IMAGES` bytes of other files, and no link.
fn folder_limits(folder: &Path) -> Vec<String> {
    let mut lines = vec![];
    let (mut files, mut images, mut stack) = (0usize, 0u64, vec![folder.to_path_buf()]);
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let (path, Ok(meta)) = (e.path(), e.path().symlink_metadata()) else { continue };
            let shown = path.strip_prefix(folder.parent().unwrap_or(folder)).unwrap_or(&path).display().to_string();
            if meta.file_type().is_symlink() {
                lines.push(format!("FAIL: widgets folder: {shown} is a link: a widget's files are never linked"));
            } else if meta.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|x| x == "slint") {
                files += 1;
                if meta.len() > MOST_BYTES {
                    lines.push(format!("FAIL: widgets folder: {shown} is {} bytes, more than {MOST_BYTES}", meta.len()));
                }
            } else {
                images += meta.len();
            }
        }
    }
    if files > MOST_FILES {
        lines.push(format!("FAIL: widgets folder: {files} widget files, more than {MOST_FILES}"));
    }
    if images > MOST_IMAGES {
        lines.push(format!("FAIL: widgets folder: {images} bytes of images, more than {MOST_IMAGES}"));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::Screen;

    /// Two checks at once (two editors' UI threads, two programs) write temporary files of their own.
    #[test]
    fn each_verdicts_write_has_its_own_part_file() {
        let data = Path::new("/data");
        let (a, b) = (part_file(data), part_file(data));
        assert_ne!(a, b);
        assert!(a.starts_with(data) && a.to_string_lossy().contains(&std::process::id().to_string()), "{a:?}");
    }

    /// The embedding works at this Slint version: a widget compiled here is drawn inside the shell's compiled tree.
    /// It fails when a Slint upgrade changes ComponentContainer, ComponentFactory or create_embedded.
    #[test]
    fn a_runtime_widget_draws_in_the_shell() {
        let mut s = Screen::new();
        s.frame();
        let before = s.pixels.clone();
        let shown = show(&s.ui, compile(ADSR, None).unwrap(), 2, 4);
        s.frame();
        assert!(shown.instance.borrow().is_some(), "the slot asked the factory for an instance");
        assert_ne!(before, s.pixels, "the widget drew");
        let drawn = s.pixels.clone();
        shown.values.set_row_data(2, Value::Number(0.9));
        assert!(s.frame().is_some(), "a value the host changes redraws the widget");
        assert_ne!(drawn, s.pixels);
    }

    /// A vocabulary widget compiles from its embedded source (no temp files), and the audit passes.
    #[test]
    fn vocabulary_adsr_compiles_and_audits() {
        let _s = Screen::new();
        let (d, served) = compile_widget_for(Path::new(VOCABULARY_DIR), "adsr.slint", "Adsr", 4).expect("vocabulary ADSR");
        assert!(served.is_empty(), "vocabulary widgets have no disk files");
        assert_eq!(d.name(), "Adsr");
    }

    /// An unknown vocabulary widget falls back.
    #[test]
    fn unknown_vocabulary_widget_is_an_error() {
        let _s = Screen::new();
        let e = compile_widget_for(Path::new(VOCABULARY_DIR), "nope.slint", "Nope", 0);
        assert!(e.is_err(), "unknown vocabulary widget must fail");
    }

    /// The vocabulary ADSR compiles at a narrow width without division by zero.
    #[test]
    fn vocabulary_adsr_compiles_for_narrow_width() {
        let _s = Screen::new();
        let (d, _) = compile_widget_for(Path::new(VOCABULARY_DIR), "adsr.slint", "Adsr", 4).unwrap();
        let alone = Alone::new(&d, 4, 0, (48, 32), 1.);
        assert!(alone.is_ok(), "narrow width must not crash: {}", alone.err().unwrap_or_default());
    }

    /// `passed()` uses the vocabulary flag, not the plugin ID.
    #[test]
    fn passed_uses_vocabulary_flag_not_plugin_id() {
        let make = |plugin: &str, vocabulary: bool| Key {
            plugin: plugin.into(), version: String::new(), file: String::new(), digest: 0,
            component: String::new(), build: BUILD, vocabulary,
        };
        UNCHECKED_ALLOWED.with(|u| u.set(false));
        assert!(passed(&make("oscairn", true)), "vocabulary=true passes");
        assert!(!passed(&make("oscairn", false)), "plugin=oscairn without vocabulary=true does not pass");
        assert!(!passed(&make("other", false)), "third-party without verdict does not pass");
        UNCHECKED_ALLOWED.with(|u| u.set(true));
    }

    /// Imports reach the host's library only: no other path is read (the default loader reads any).
    #[test]
    fn a_widget_reads_no_file_outside_its_folder() {
        let e = compile("import { X } from \"/etc/passwd\";\nexport component W inherits Rectangle {}\n", None).err().expect("refused");
        assert!(e.contains("outside the widget's folder"), "{e}");
    }

    /// Elements the compiler resolved to native classes are refused by name: a focus scope, text input, drag and drop
    /// (they passed before: the name was looked for on the builtin only, which a resolved element no longer has).
    #[test]
    fn a_widget_may_not_take_the_focus_text_or_a_drag() {
        let dir = std::env::temp_dir().join(format!("oscairn-widget-native-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let head = "import { OscairnWidget } from \"@oscairn/widget-1.slint\";\n";
        let sources = [
            ("FocusScope", "export component W inherits OscairnWidget { FocusScope { key-pressed(e) => { accept } } }"),
            ("FocusScope", "component Box inherits FocusScope { }\nexport component W inherits OscairnWidget { Box { } }"),
            ("TextInput", "export component W inherits OscairnWidget { TextInput { } }"),
            ("DragArea", "export component W inherits OscairnWidget { DragArea { } }"),
            ("DropArea", "export component W inherits OscairnWidget { DropArea { } }"),
        ];
        for (k, (name, body)) in sources.iter().enumerate() {
            std::fs::write(dir.join(format!("w{k}.slint")), format!("{head}{body}\n")).unwrap();
            let e = compile_widget(&dir, &format!("w{k}.slint"), "W").err().unwrap_or_else(|| panic!("{body} compiled"));
            assert!(e.contains(&format!("may not have a {name}")), "{body}: {e}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Whether dropping compiled definitions frees their memory: resident size and the allocator's bytes in use, before,
    /// with 32 cached and after dropping them, over cycles (#624). `cargo test --release --features widgets
    /// drop_frees -- --ignored --nocapture`.
    #[test]
    #[ignore]
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))] // in_use reads the allocator, which only these have
    fn drop_frees() {
        #[cfg(target_os = "macos")]
        fn in_use() -> u64 {
            let mut s: libc::malloc_statistics_t = unsafe { std::mem::zeroed() };
            unsafe { libc::malloc_zone_statistics(std::ptr::null_mut(), &mut s) };
            s.size_in_use as u64 / 1024
        }
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        fn in_use() -> u64 {
            (unsafe { libc::mallinfo2() }.uordblks / 1024) as u64
        }
        let _s = Screen::new();
        compile(ADSR, None).unwrap();
        println!("start: resident {} KiB, in use {} KiB", resident_kib(), in_use());
        for cycle in 0..6 {
            let cached: Vec<ComponentDefinition> = (0..32).map(|i| compile(&ADSR.replace("Adsr inherits", &format!("Adsr{cycle}x{i} inherits")), None).unwrap()).collect();
            let (r, u) = (resident_kib(), in_use());
            drop(cached);
            println!("cycle {cycle}: 32 cached resident {r} KiB in use {u} KiB; dropped resident {} KiB in use {} KiB", resident_kib(), in_use());
        }
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        {
            unsafe { libc::malloc_trim(0) };
            println!("after malloc_trim: resident {} KiB, in use {} KiB", resident_kib(), in_use());
        }
    }

    /// The numbers of RFC 0051's Device cost on this computer: `cargo test --release --features widgets measure -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn measure() {
        let mut s = Screen::new();
        s.set_scale(1.55);
        s.frame();
        let before = resident_kib();
        let first = compile(ADSR, None).unwrap();
        let one = resident_kib();
        let cached: Vec<ComponentDefinition> = (1..32).map(|i| compile(&ADSR.replace("Adsr inherits", &format!("Adsr{i} inherits")), None).unwrap()).collect();
        println!("resident KiB: before a widget {before}, after a compile {one}, with 32 cached {}", resident_kib());
        drop((first, cached));
        let big = stress(64 * 1024);
        for (name, source) in [("sample", ADSR.to_string()), ("stress", big)] {
            let (d, cold) = timed(&source);
            let d = d.unwrap();
            let warm = median((0..10).map(|_| timed(&source).1).collect());
            for place in [1, 2] {
                let shown = show(&s.ui, d.clone(), place, 4);
                let t = Instant::now();
                s.frame();
                let first = ms(t.elapsed());
                let mut frames: Vec<f64> = (0..200)
                    .map(|f| {
                        for i in 0..4 {
                            shown.values.set_row_data(i, Value::Number(0.5 + 0.45 * ((f + i) as f64 * 0.1).sin()));
                        }
                        let t = Instant::now();
                        s.frame();
                        ms(t.elapsed())
                    })
                    .collect();
                frames.sort_by(f64::total_cmp);
                println!(
                    "{name} {} bytes: compile cold {cold:.2} ms warm {warm:.2} ms; at {}: first frame {first:.2} ms, frames p50 {:.3} p90 {:.3} max {:.3} ms, painted {} px",
                    source.len(),
                    if place == 1 { "pane" } else { "page" },
                    frames[100],
                    frames[180],
                    frames[199],
                    s.painted
                );
                s.ui.global::<WidgetProbe>().set_place(0);
                s.frame();
            }
        }
        for n in [100, 1_000, 10_000, 50_000, 200_000] {
            let rss = resident_kib();
            let (d, c) = timed(&repeater(n));
            let t = Instant::now();
            let shown = show(&s.ui, d.unwrap(), 2, 0);
            s.frame();
            println!("repeater {n}: compile {c:.2} ms, instance and first frame {:.1} ms, resident +{} KiB", ms(t.elapsed()), resident_kib().saturating_sub(rss));
            drop(shown);
            s.ui.global::<WidgetProbe>().set_place(0);
            s.frame();
        }
    }
}

#[cfg(test)]
mod limits {
    use super::*;

    /// A hostile layout's place or a huge window cannot size a widget's pixel buffer past the limits (#969).
    #[test]
    fn a_widget_is_drawn_alone_within_its_pixel_limits() {
        assert_eq!(physical((f32::INFINITY, 1e12), 2.), (MOST_SIDE, MOST_SIDE));
        assert_eq!(physical((f32::NAN, -5.), 1.), (1, 1));
        let doc = serde_json::json!({"screen": {"grid": {"columns": 12, "rows": 8}}});
        let w = serde_json::json!({"place": {"w": 1e300, "h": 1e300}});
        assert_eq!(check_size(&doc, &w), (CHECK_SCREEN.0 as u32, CHECK_SCREEN.1 as u32));
        let _s = crate::tests::Screen::new();
        let source = "export component W inherits Window { }";
        let d = definition(block_on(compiler(None, Default::default()).build_from_source(source.into(), PathBuf::from("w.slint"))), None).unwrap();
        assert!(Alone::new(&d, 0, 0, (MOST_SIDE, MOST_SIDE), 1.).is_err(), "a buffer past MOST_AREA is refused");
        assert!(Alone::new(&d, 0, 0, (u32::MAX, u32::MAX), 1.).is_err(), "and one whose area overflows");
        assert!(Alone::new(&d, 0, 0, (64, 32), 1.).is_ok());
    }
}
