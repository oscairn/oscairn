// SPDX-License-Identifier: AGPL-3.0-or-later
#include "oscairn/layout.h"
#include "sheredom/json.h"
#include "JsonInput.h"
#include <algorithm>
#include <cstring>
#include <initializer_list>
#include <memory>
#include <optional>
#include <string>
#include <vector>

// Validates an oscairn.layout file (docs/layout-file.md). The reference implementation of the
// format's schema: anything the Rust UI renderer relies on is checked here, at the plugin check,
// so a layout ships only if it is well formed and lets no parameter reference dangle.

namespace oscairn
{
    namespace
    {
        using V = const json_value_s*;
        using Opt = std::optional<std::string>;

        Opt problem(const std::string& file, const std::string& path, const std::string& what)
        {
            return {file + path + " " + what};
        }
        Opt missing(const std::string& file, const std::string& path, const std::string& key)
        {
            return problem(file, path, "needs a \"" + key + "\"");
        }
        // A JSON string member, or the problem with {file}{path}.
        Opt stringMember(V obj, const char* key, const std::string& file, const std::string& path, std::string& out, std::size_t limit = 256)
        {
            const V v = detail::member(obj, key);
            if(!v) return missing(file, path, key);
            if(v->type != json_type_string) return problem(file, path, std::string("\"") + key + "\" is not a string");
            const auto* s = static_cast<const json_string_s*>(v->payload);
            if(s->string_size > limit) return problem(file, path, std::string("\"") + key + "\" is too long");
            out.assign(s->string, s->string_size);
            return {};
        }
        Opt numberMember(V obj, const char* key, const std::string& file, const std::string& path, double& out)
        {
            const V v = detail::member(obj, key);
            if(!v) return missing(file, path, key);
            if(v->type != json_type_number) return problem(file, path, std::string("\"") + key + "\" is not a number");
            out = std::strtod(std::string(static_cast<const json_number_s*>(v->payload)->number, static_cast<const json_number_s*>(v->payload)->number_size).c_str(), nullptr);
            return {};
        }

        // The format is strict: a field it does not define is refused, so a typo is never silently
        // ignored by the renderer.
        Opt onlyKeys(V obj, std::initializer_list<const char*> allowed, const std::string& file, const std::string& path)
        {
            for(auto* m = static_cast<const json_object_s*>(obj->payload)->start; m; m = m->next)
            {
                const std::string name(m->name->string, m->name->string_size);
                if(std::none_of(allowed.begin(), allowed.end(), [&](const char* k) { return name == k; }))
                    return problem(file, path + "/" + name, "is a field the format does not define");
            }
            return {};
        }

        // The grid `place` is in cells of: screen.grid, 12 columns by 8 rows when a file gives none.
        struct Grid { long long columns = 12, rows = 8; };

        // A whole-number member of obj, or the problem.
        Opt wholeMember(V obj, const char* key, const std::string& file, const std::string& path, long long& out)
        {
            double d = 0;
            if(auto e = numberMember(obj, key, file, path, d); e) return e;
            if(d != static_cast<double>(static_cast<long long>(d))) return problem(file, path + "/" + key, "is not a whole number");
            out = static_cast<long long>(d);
            return {};
        }

        // An element's `place`: x, y, w, h in grid cells, inside the grid.
        Opt place(V v, const std::string& file, const std::string& path, const Grid& grid)
        {
            if(!v) return {};
            if(v->type != json_type_object) return problem(file, path, "is not an object");
            if(auto e = onlyKeys(v, {"x", "y", "w", "h"}, file, path); e) return e;
            long long x, y, w, h;
            if(auto e = wholeMember(v, "x", file, path, x); e) return e;
            if(auto e = wholeMember(v, "y", file, path, y); e) return e;
            if(auto e = wholeMember(v, "w", file, path, w); e) return e;
            if(auto e = wholeMember(v, "h", file, path, h); e) return e;
            if(x < 0 || y < 0 || w < 1 || h < 1) return problem(file, path, "needs x and y of zero or more, w and h of one or more");
            if(x + w > grid.columns || y + h > grid.rows) return problem(file, path, "does not fit the screen's grid (" + std::to_string(grid.columns) + " by " + std::to_string(grid.rows) + " cells)");
            return {};
        }

        // A parameter reference: module (a module path), field (an oscairn.ui field name or ""
        // for a plain parameter) and index (an integer, or "{i}" in a table's column or a
        // detail). "index" may be a number (the usual case) or the placeholder string.
        // Or {"id": N}, the plugin's CLAP parameter id alone: the way to tell apart plain parameters that share a module.
        struct Ref { std::string module, field, index; std::optional<uint32_t> id; };
        Opt ref(V v, const std::string& file, const std::string& path, Ref& out)
        {
            if(!v || v->type != json_type_object) return problem(file, path, "parameter reference is not an object");
            if(detail::member(v, "id"))
            {
                if(auto e = onlyKeys(v, {"id"}, file, path); e) return e;
                long long n = 0;
                if(auto e = wholeMember(v, "id", file, path, n); e) return e;
                if(n < 0 || n > 0xFFFFFFFFll) return problem(file, path, "\"id\" is not a parameter id");
                out.id = uint32_t(n);
                return {};
            }
            if(auto e = onlyKeys(v, {"module", "field", "index"}, file, path); e) return e;
            if(auto e = stringMember(v, "module", file, path, out.module); e) return e;
            const V index = detail::member(v, "index");
            if(!index) return missing(file, path, "index");
            if(index->type == json_type_number)
                out.index.assign(static_cast<const json_number_s*>(index->payload)->number, static_cast<const json_number_s*>(index->payload)->number_size);
            else if(index->type == json_type_string)
                out.index.assign(static_cast<const json_string_s*>(index->payload)->string, static_cast<const json_string_s*>(index->payload)->string_size);
            else return problem(file, path, "\"index\" is not a number or \"{i}\"");
            const V field = detail::member(v, "field");
            if(field && field->type == json_type_string) out.field.assign(static_cast<const json_string_s*>(field->payload)->string, static_cast<const json_string_s*>(field->payload)->string_size);
            else if(field) return problem(file, path, "\"field\" is not a string");
            return {};
        }

        // One reference, either concrete (`row` empty) or the `row`-th of a table or detail:
        // "{i}" in the reference is replaced by `row`, then it must resolve to a parameter the
        // plugin declares with the same module, field and index.
        Opt resolve(const Ref& in, const std::optional<long long>& row, const std::string& file, const std::string& path, const std::vector<Control::ParamInfo>& ps)
        {
            if(in.id)
            {
                if(std::none_of(ps.begin(), ps.end(), [&](const Control::ParamInfo& p) { return p.id == *in.id; }))
                    return problem(file, path, "resolves to no parameter with id " + std::to_string(*in.id));
                return {};
            }
            Ref r = in;
            const auto own = [&](std::string& s) -> Opt {
                if(s.find("{i}") == std::string::npos) return {};
                if(!row) return problem(file, path, "uses {i} where no table row or detail selection is bound");
                size_t at;
                while((at = s.find("{i}")) != std::string::npos) s.replace(at, 3, std::to_string(*row));
                return {};
            };
            if(auto e = own(r.module); e) return e;
            if(auto e = own(r.field); e) return e;
            if(auto e = own(r.index); e) return e;
            char* end = nullptr;
            const long long idx = std::strtoll(r.index.c_str(), &end, 10);
            if(end != r.index.c_str() + r.index.size() || idx < 0) return problem(file, path, "\"index\" is not a whole number");
            const uint32_t field = fieldNamed(r.field);
            if(!r.field.empty() && field == OSCAIRN_FIELD_NONE) return problem(file, path, "\"field\" \"" + r.field + "\" is not an oscairn.ui field");
            std::string names;
            int found = 0;
            for(const auto& p : ps)
                if(p.module == r.module && p.field == field && p.index == uint64_t(idx))
                    names += (found++ ? ", " : "") + std::string("\"") + p.name + "\" (id " + std::to_string(p.id) + ")";
            if(found > 1) return problem(file, path, "matches " + std::to_string(found) + " parameters, " + names + "; refer to one by {\"id\": N}");
            if(!found) return problem(file, path, "resolves to no parameter \"" + (r.module.empty() ? "" : r.module) + "\"/" + (r.field.empty() ? "plain" : r.field) + "/" + std::to_string(idx));
            return {};
        }

        // A visibility rule, one of two forms: a parameter's value (`parameter`, `value`), or the
        // selected row of one of the page's tables (`table`, `rows`: the row numbers it shows for).
        Opt visible(V v, const std::string& file, const std::string& path, const std::vector<Control::ParamInfo>& ps,
                    const std::vector<std::pair<std::string, long long>>& tables)
        {
            if(!v) return {};
            if(v->type != json_type_object) return problem(file, path, "visibility rule is not an object");
            if(detail::member(v, "table"))
            {
                if(auto e = onlyKeys(v, {"table", "rows"}, file, path); e) return e;
                std::string id;
                if(auto e = stringMember(v, "table", file, path, id); e) return e;
                const auto table = std::find_if(tables.begin(), tables.end(), [&](const auto& t) { return t.first == id; });
                if(table == tables.end()) return problem(file, path + "/table", "points to no table on the page: \"" + id + "\"");
                const V rows = detail::member(v, "rows");
                if(!rows || rows->type != json_type_array || !static_cast<const json_array_s*>(rows->payload)->start) return missing(file, path, "rows");
                std::size_t n = 0;
                for(auto* r = static_cast<const json_array_s*>(rows->payload)->start; r; r = r->next, ++n)
                {
                    const auto* num = r->value->type == json_type_number ? static_cast<const json_number_s*>(r->value->payload) : nullptr;
                    const std::string text = num ? std::string(num->number, num->number_size) : std::string();
                    char* end = nullptr;
                    const long long row = std::strtoll(text.c_str(), &end, 10);
                    if(!num || end != text.c_str() + text.size() || row < 1 || row > table->second)
                        return problem(file, path + "/rows/" + std::to_string(n), "is not a row of table \"" + id + "\" (1 to " + std::to_string(table->second) + ")");
                }
                return {};
            }
            if(auto e = onlyKeys(v, {"parameter", "value"}, file, path); e) return e;
            Ref r;
            if(auto e = ref(detail::member(v, "parameter"), file, path + "/parameter", r); e) return e;
            if(auto e = resolve(r, {}, file, path + "/parameter", ps); e) return e;
            if(!detail::member(v, "value") || detail::member(v, "value")->type != json_type_number) return missing(file, path, "value");
            return {};
        }

        // A page's elements. `rows` is empty for a page proper and set to a row count while
        // walking a table's or a detail's children, so "{i}" expands over that range. `tables`
        // holds each page table's id and row count, so a detail's {i} spells its range.
        Opt elements(V list, const std::string& file, const std::string& path, const std::optional<long long>& rows, const std::vector<Control::ParamInfo>& ps,
                     std::vector<std::pair<std::string, long long>>& tables, const Grid& grid)
        {
            if(!list || list->type != json_type_array) return problem(file, path, "is not an array of elements");
            std::vector<const json_value_s*> raw;
            for(auto* e = static_cast<const json_array_s*>(list->payload)->start; e; e = e->next) raw.push_back(e->value);
            // A page proper: learn every table's id and row count first, so a detail's {i} can
            // spell its range wherever the detail comes.
            if(!rows)
                for(std::size_t i = 0; i < raw.size(); ++i)
                {
                    std::string kind;
                    if(stringMember(raw[i], "element", file, path + "/" + std::to_string(i), kind).has_value() || kind != "table") continue;
                    std::string id;
                    if(stringMember(raw[i], "id", file, path + "/" + std::to_string(i), id).has_value()) continue; // no detail can point to it
                    const V rv = detail::member(raw[i], "rows");
                    if(!rv || rv->type != json_type_number) return missing(file, path + "/" + std::to_string(i), "rows");
                    const long long count = std::strtoll(std::string(static_cast<const json_number_s*>(rv->payload)->number, static_cast<const json_number_s*>(rv->payload)->number_size).c_str(), nullptr, 10);
                    if(count < 1) return problem(file, path + "/" + std::to_string(i), "\"rows\" is not a whole number of rows");
                    if(std::any_of(tables.begin(), tables.end(), [&](const auto& t) { return t.first == id; })) return problem(file, path + "/" + std::to_string(i), "uses id \"" + id + "\" twice");
                    tables.emplace_back(id, count);
                }
            for(std::size_t i = 0; i < raw.size(); ++i)
            {
                const V el = raw[i];
                const std::string here = path + "/" + std::to_string(i);
                std::string kind;
                if(auto e = stringMember(el, "element", file, here, kind); e) return e;
                {
                    std::vector<const char*> allowed{"element", "label", "id", "place", "visible"};
                    if(kind == "knob" || kind == "slider" || kind == "drawbar" || kind == "switch" || kind == "list") allowed.push_back("parameter");
                    else if(kind == "label") allowed.push_back("text");
                    else if(kind == "image") allowed.push_back("source");
                    else if(kind == "view") allowed.push_back("name");
                    else if(kind == "table") allowed.insert(allowed.end(), {"rows", "columns"});
                    else if(kind == "detail") allowed.insert(allowed.end(), {"from", "elements"});
                    else return problem(file, here, "has an element type the format does not know: \""+ kind + "\"");
                    for(auto* m = static_cast<const json_object_s*>(el->payload)->start; m; m = m->next)
                    {
                        const std::string name(m->name->string, m->name->string_size);
                        if(std::none_of(allowed.begin(), allowed.end(), [&](const char* k) { return name == k; }))
                            return problem(file, here + "/" + name, "is a field the format does not define for a " + kind);
                    }
                    if(auto e = place(detail::member(el, "place"), file, here + "/place", grid); e) return e;
                    if(auto e = visible(detail::member(el, "visible"), file, here + "/visible", ps, tables); e) return e;
                }
                if(kind == "table")
                {
                    // A table's rows is a whole number of one or more, here as in the page's first
                    // pass: a table inside a detail is checked the same way, and a missing "rows"
                    // is refused by name rather than read as a table of no rows.
                    long long count = 0;
                    if(auto e = wholeMember(el, "rows", file, here, count); e) return e;
                    if(count < 1) return problem(file, here, "\"rows\" is not a whole number of rows");
                    const V columns = detail::member(el, "columns");
                    if(!columns || columns->type != json_type_array) return missing(file, here, "columns");
                    std::size_t c = 0;
                    for(auto* col = static_cast<const json_array_s*>(columns->payload)->start; col; col = col->next, ++c)
                    {
                        Ref r;
                        const std::string colPath = here + "/columns/" + std::to_string(c);
                        if(col->value->type != json_type_object) return problem(file, colPath, "is not an object");
                        if(auto e = onlyKeys(col->value, {"label", "parameter"}, file, colPath); e) return e;
                        if(auto e = ref(detail::member(col->value, "parameter"), file, colPath + "/parameter", r); e) return e;
                        for(long long k = 1; k <= count; ++k)
                            if(auto e = resolve(r, {k}, file, colPath + "/parameter", ps); e) return e;
                    }
                }
                else if(kind == "detail")
                {
                    std::string from;
                    if(auto e = stringMember(el, "from", file, here + "/from", from); e) return e;
                    const auto table = std::find_if(tables.begin(), tables.end(), [&](const auto& t) { return t.first == from; });
                    if(table == tables.end()) return problem(file, here, "points to no table on the page: \"" + from + "\"");
                    if(table->second > 64) return problem(file, here, "its table has more than 64 rows");
                    const V kids = detail::member(el, "elements");
                    if(!kids || kids->type != json_type_array) return missing(file, here, "elements");
                    for(long long k = 1; k <= table->second; ++k)
                        if(auto e = elements(kids, file, here + "/elements", {k}, ps, tables, grid); e) return e;
                }
                else
                {
                    if(kind == "knob" || kind == "slider" || kind == "drawbar" || kind == "switch" || kind == "list")
                    {
                        Ref r;
                        const std::string prPath = here + "/parameter";
                        if(auto e = ref(detail::member(el, "parameter"), file, prPath, r); e) return e;
                        if(auto e = resolve(r, rows, file, prPath, ps); e) return e;
                    }
                    else if(kind == "view")
                    {
                        static const char* const known[] = {"fm", "envelope", "keymap", "waveform"};
                        std::string name;
                        if(auto e = stringMember(el, "name", file, here + "/name", name); e) return e;
                        if(std::none_of(std::begin(known), std::end(known), [&](const char* k) { return name == k; }))
                            return problem(file, here, "names a rich view oscairn.ui does not use: \"" + name + "\"");
                    }
                    else if(kind == "label" || kind == "image")
                    {
                        if(kind == "image")
                        {
                            const V src = detail::member(el, "source");
                            if(!src || src->type != json_type_string || static_cast<const json_string_s*>(src->payload)->string_size == 0) return missing(file, here, "source");
                        }
                    }
                    else return problem(file, here, "has an element type the format does not know: \"" + kind + "\"");
                }
            }
            return {};
        }
    }

    std::string layoutError(const std::string& text, const std::string& file, const std::vector<Control::ParamInfo>& parameters)
    {
        const auto fail = [&](const std::string& path, const std::string& what) { return file + path + " " + what; };
        if(const auto e = detail::jsonPreflight(text, 40); !e.empty()) return fail("", "is not valid JSON: " + std::string(e));
        const std::unique_ptr<json_value_s, decltype(&std::free)> doc{json_parse(text.data(), text.size()), &std::free};
        if(!doc) return fail("", "is not valid JSON");
        const V root = doc.get();
        if(!root || root->type != json_type_object) return fail("", "is not a JSON object");
        if(auto e = onlyKeys(root, {"format", "version", "screen", "name", "logo", "palette", "pages"}, file, ""); e) return *e;
        std::string f;
        if(auto e = stringMember(root, "format", file, "", f); e) return *e;
        if(f != "oscairn.layout") return fail("", "is not an oscairn.layout file (its \"format\" is not \"oscairn.layout\")");
        const V version = detail::member(root, "version");
        if(!version || version->type != json_type_number || std::string(static_cast<const json_number_s*>(version->payload)->number, static_cast<const json_number_s*>(version->payload)->number_size) != "1")
            return fail("", "is not oscairn.layout version 1");
        // The screen: a mode the RFC defines and a minimum size.
        const V screen = detail::member(root, "screen");
        if(!screen || screen->type != json_type_object) return fail("/screen", "is missing");
        Grid grid;
        {
            if(auto e = onlyKeys(screen, {"mode", "min", "grid"}, file, "/screen"); e) return *e;
            std::string mode;
            if(auto e = stringMember(screen, "mode", file, "/screen", mode); e) return *e;
            if(mode != "full" && mode != "compact") return fail("/screen/mode", "is a screen mode the RFC does not define: \"" + mode + "\"");
            const V min = detail::member(screen, "min");
            if(!min || min->type != json_type_object) return fail("/screen/min", "is missing");
            if(auto e = onlyKeys(min, {"width", "height"}, file, "/screen/min"); e) return *e;
            if(const V g = detail::member(screen, "grid"))
            {
                if(g->type != json_type_object) return fail("/screen/grid", "is not an object");
                if(auto e = onlyKeys(g, {"columns", "rows"}, file, "/screen/grid"); e) return *e;
                if(auto e = wholeMember(g, "columns", file, "/screen/grid", grid.columns); e) return *e;
                if(auto e = wholeMember(g, "rows", file, "/screen/grid", grid.rows); e) return *e;
                if(grid.columns < 1 || grid.rows < 1 || grid.columns > 64 || grid.rows > 64) return fail("/screen/grid", "needs columns and rows from 1 to 64");
            }
            double w = 0, h = 0;
            if(auto e = numberMember(min, "width", file, "/screen/min", w); e) return *e;
            if(auto e = numberMember(min, "height", file, "/screen/min", h); e) return *e;
            if(w < 1 || h < 1) return fail("/screen/min", "needs a width and height of at least one");
        }
        const V pages = detail::member(root, "pages");
        if(!pages || pages->type != json_type_array) return fail("/pages", "is missing");
        auto* list = static_cast<const json_array_s*>(pages->payload);
        if(!list->start) return fail("/pages", "needs at least one page");
        std::size_t n = 0;
        for(auto* p = list->start; p; p = p->next, ++n)
        {
            const std::string path = "/pages/" + std::to_string(n);
            if(!p->value || p->value->type != json_type_object) return fail(path, "is not a page object");
            if(auto e = onlyKeys(p->value, {"id", "title", "elements"}, file, path); e) return *e;
            const V elementsNode = detail::member(p->value, "elements");
            std::vector<std::pair<std::string, long long>> tables; // this page's tables, for its details
            if(!elementsNode || elementsNode->type != json_type_array) return fail(path + "/elements", "is missing");
            if(const auto e = elements(elementsNode, file, path + "/elements", {}, parameters, tables, grid); e) return *e;
        }
        return {};
    }
}
