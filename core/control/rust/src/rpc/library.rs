// SPDX-License-Identifier: AGPL-3.0-or-later
//! Library browsing, folder, and item metadata JSON-RPC handlers, matching `core/control/src/json_rpc.cpp`.

use super::{array, boolean, fields, integer, invalid, join, string, Failure, Result};
use crate::files::library::{fields_json, LibraryQuery};
use crate::json::{quote, Value};
use crate::session::{LibraryError, PerformanceInfo, RemovalWarning, Session};

pub(super) fn warnings_json(warnings: &[RemovalWarning]) -> String {
    warnings
        .iter()
        .map(|w| format!(r#"{{"kind":{},"id":{},"name":{}}}"#, quote(&w.kind), quote(&w.id), quote(&w.name)))
        .collect::<Vec<_>>()
        .join(",")
}

fn map_error(err: LibraryError) -> Failure {
    match err {
        LibraryError::Invalid(msg) => Failure::new(-32602, msg),
        LibraryError::Failed(msg) => Failure::new(-32005, msg),
    }
}

fn failed(msg: String) -> Failure {
    Failure::new(-32005, msg)
}

pub(super) fn handle(session: &mut Session, method: &str, p: &Value) -> Result<String> {
    match method {
        "library.types" => {
            fields(p, &[])?;
            let mut out = Vec::new();
            for t in session.library_types().map_err(failed)? {
                out.push(format!(
                    r#"{{"id":{},"kind":{},"name":{},"plural":{},"storage":{},"owner":{},"readOnly":{}}}"#,
                    quote(&t.id),
                    quote(&t.kind),
                    quote(&t.name),
                    quote(&t.plural),
                    quote(&t.storage),
                    quote(&t.owner),
                    if t.read_only { "true" } else { "false" }
                ));
            }
            Ok(format!(r#"{{"types":{}}}"#, join(&out)))
        }
        "library.libraries" => {
            fields(p, &[])?;
            let mut out = Vec::new();
            for l in session.libraries().map_err(failed)? {
                out.push(format!(r#"{{"id":{},"name":{},"items":{}}}"#, quote(&l.id), quote(&l.name), l.items));
            }
            Ok(format!(r#"{{"libraries":{}}}"#, join(&out)))
        }
        "library.folders" => {
            fields(p, &[])?;
            let out: Vec<String> = session.library_folders().map_err(failed)?.iter().map(|f| quote(f)).collect();
            Ok(format!(r#"{{"folders":{}}}"#, join(&out)))
        }
        "library.addFolder" | "library.removeFolder" => {
            fields(p, &["folder"])?;
            let folder = string(p.member("folder"))?;
            if method == "library.addFolder" {
                session.add_library_folder(folder).map_err(map_error)?;
            } else {
                session.remove_library_folder(folder).map_err(map_error)?;
            }
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "library.rescan" => {
            fields(p, &[])?;
            let items = session.library_rescan().map_err(failed)?;
            Ok(format!(r#"{{"items":{items}}}"#))
        }
        "library.query" => query(session, p),
        "library.favorite" => {
            fields(p, &["id", "favorite"])?;
            let id = string(p.member("id"))?;
            let favorite = boolean(p.member("favorite"))?;
            session.library_favorite(id, favorite).map_err(failed)?;
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "library.tag" => {
            fields(p, &["tag", "hidden", "color"])?;
            let tag = string(p.member("tag"))?;
            let hidden = p.member("hidden").is_some() && boolean(p.member("hidden"))?;
            let color = match p.member("color") {
                Some(v) => string(Some(v))?,
                None => "",
            };
            session.library_tag(tag, hidden, color).map_err(map_error)?;
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "library.edit" => {
            fields(p, &["id", "name", "description", "tags", "color"])?;
            let mut info = PerformanceInfo {
                name: string(p.member("name"))?.to_owned(),
                description: string(p.member("description"))?.to_owned(),
                ..PerformanceInfo::default()
            };
            for t in array(p.member("tags"), 32, 0)? {
                info.tags.push(string(Some(t))?.to_owned());
            }
            if let Some(c) = p.member("color") {
                info.color = string(Some(c))?.to_owned();
            }
            let id = string(p.member("id"))?;
            session.library_edit(id, &info).map_err(failed)?;
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "library.copy" => {
            fields(p, &["id"])?;
            let id = string(p.member("id"))?;
            let copied = session.library_copy(id).map_err(failed)?;
            Ok(format!(r#"{{"id":{}}}"#, quote(&copied)))
        }
        "library.delete" => {
            fields(p, &["id"])?;
            let id = string(p.member("id"))?;
            let warnings = session.delete_library_item(id).map_err(failed)?;
            let extra = if warnings.is_empty() { String::new() } else { format!(",\"warnings\":[{}]", warnings_json(&warnings)) };
            Ok(format!(r#"{{"accepted":true{extra}}}"#))
        }
        _ => Err(Failure::new(-32601, "Method not found")),
    }
}

fn query(session: &mut Session, p: &Value) -> Result<String> {
    fields(p, &["text", "tags", "favorites", "recent", "limit", "kind", "type", "source", "id", "maxVersion", "fits"])?;
    let mut q = LibraryQuery::default();
    if let Some(id) = p.member("id") {
        let id = string(Some(id))?;
        if id.is_empty() {
            return Err(invalid("Empty library ID"));
        }
        q.id = id.to_owned();
    }
    if let Some(source) = p.member("source") {
        let source = string(Some(source))?;
        if source.is_empty() {
            return Err(invalid("Empty library source"));
        }
        q.source = source.to_owned();
    }
    if let Some(kind) = p.member("kind") {
        let kind = string(Some(kind))?;
        if session.indexed_item_type(kind).map_err(failed)?.is_none_or(|(_, k)| k != kind) {
            return Err(invalid("Unknown library kind"));
        }
        q.kind = kind.to_owned();
    }
    if let Some(t) = p.member("type") {
        if let Value::String(s) = t {
            q.types.push(s.clone());
        } else {
            for x in array(Some(t), 32, 1)? {
                q.types.push(string(Some(x))?.to_owned());
            }
        }
        for x in &q.types {
            if session.indexed_item_type(x).map_err(failed)?.is_none_or(|(id, _)| id != *x) {
                return Err(invalid("Unknown item type"));
            }
        }
    }
    if let Some(text) = p.member("text") {
        q.text = string(Some(text))?.to_owned();
    }
    if let Some(tags) = p.member("tags") {
        for t in array(Some(tags), 32, 0)? {
            q.tags.push(string(Some(t))?.to_owned());
        }
    }
    if let Some(fav) = p.member("favorites") {
        q.favorites = boolean(Some(fav))?;
    }
    if let Some(rec) = p.member("recent") {
        q.recent = boolean(Some(rec))?;
    }
    if let Some(lim) = p.member("limit") {
        let n = integer(Some(lim), u32::MAX)?;
        if n == 0 || n > 1000 {
            return Err(invalid("Invalid limit"));
        }
        q.limit = n;
    }
    // RFC 0052: a picker's document version and its filter's plain value.
    if let Some(v) = p.member("maxVersion") {
        q.max_version = integer(Some(v), u32::MAX)?;
    }
    if let Some(f) = p.member("fits") {
        fields(f, &["field", "value"])?;
        let field = string(f.member("field"))?;
        if !crate::files::info::fits_field(field) {
            return Err(invalid("Invalid fits field"));
        }
        q.fits = Some((field.to_owned(), super::whole(f.member("value"))?));
    }
    let r = session.library_query(&q).map_err(failed)?;
    let mut items = Vec::with_capacity(r.items.len());
    for entry in &r.items {
        let i = &entry.item;
        let tags: Vec<String> = i.tags.iter().map(|t| quote(t)).collect();
        let unfit = if entry.unfit.is_empty() { String::new() } else { format!(r#","unfit":{}"#, quote(&entry.unfit)) };
        let missing = if entry.missing { r#","missing":true"# } else { "" };
        let read_only = if i.read_only { r#","readOnly":true"# } else { "" };
        let in_place = if i.in_place { r#","inPlace":true"# } else { "" };
        let fields_str = if i.fields.is_empty() { String::new() } else { format!(r#","fields":{}"#, fields_json(&i.fields)) };
        items.push(format!(
            r#"{{"id":{},"kind":{},"type":{},"name":{},"description":{},"path":{},"tags":{},"favorite":{},"recent":{},"color":{},"revision":{},"hash":{},"version":{},"library":{}{unfit}{missing}{read_only}{in_place}{fields_str}}}"#,
            quote(&i.id),
            quote(&i.kind),
            quote(&entry.type_id),
            quote(&i.name),
            quote(&i.description),
            quote(&i.path),
            join(&tags),
            if i.favorite { "true" } else { "false" },
            i.recent,
            quote(&i.color),
            quote(&i.revision),
            quote(&i.hash),
            i.version,
            quote(&i.library)
        ));
    }
    let counts: Vec<String> = r.tags.iter().map(|(tag, n)| format!(r#"{{"tag":{},"count":{n}}}"#, quote(tag))).collect();
    let colors: Vec<String> = r.tag_colors.iter().map(|(tag, color)| format!(r#"{{"tag":{},"color":{}}}"#, quote(tag), quote(color))).collect();
    let quoted = |list: &[String]| join(&list.iter().map(|t| quote(t)).collect::<Vec<_>>());
    Ok(format!(
        r#"{{"items":{},"tags":{},"total":{},"tagColors":{},"hiddenTags":{},"sources":{},"typeTags":{}}}"#,
        join(&items),
        join(&counts),
        r.total,
        join(&colors),
        quoted(&r.hidden_tags),
        quoted(&r.sources),
        quoted(&r.type_tags)
    ))
}
