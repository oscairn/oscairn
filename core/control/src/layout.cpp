// SPDX-License-Identifier: AGPL-3.0-or-later
#include "oscairn/layout.h"
#include "sheredom/json.h"
#include "JsonInput.h"
#include <cstdlib>
#include <climits>
#include <cmath>
#include <algorithm>
#include <cctype>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iterator>
#include <set>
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
        // The parameter a reference names, once resolve has checked that it does: by id, or by module,
        // field and index with {i} expanded for the table row or detail selection.
        const Control::ParamInfo* resolved(const Ref& in, const std::optional<long long>& row, const std::vector<Control::ParamInfo>& ps)
        {
            if(in.id)
            {
                const auto p = std::find_if(ps.begin(), ps.end(), [&](const Control::ParamInfo& q) { return q.id == *in.id; });
                return p == ps.end() ? nullptr : &*p;
            }
            Ref r = in;
            if(row)
                for(auto* s : {&r.module, &r.field, &r.index})
                    for(auto at = s->find("{i}"); at != std::string::npos; at = s->find("{i}")) s->replace(at, 3, std::to_string(*row));
            const long long idx = std::strtoll(r.index.c_str(), nullptr, 10);
            const uint32_t field = fieldNamed(r.field);
            for(const auto& p : ps)
                if(p.module == r.module && p.field == field && p.index == uint64_t(idx)) return &p;
            return nullptr;
        }
        // A range's ends are of one kind: a key's with a key's, a velocity's with a velocity's, and
        // anything else with anything else.
        int kindOf(uint32_t field)
        {
            if(field == OSCAIRN_FIELD_KEY_LOW || field == OSCAIRN_FIELD_KEY_HIGH) return 1;
            if(field == OSCAIRN_FIELD_VELOCITY_LOW || field == OSCAIRN_FIELD_VELOCITY_HIGH) return 2;
            return 0;
        }

        // RFC 0052's picker id and filter field: 1 to 32 bytes of lowercase letters, digits and '-'.
        bool lowerWord(const std::string& s)
        {
            return !s.empty() && s.size() <= 32 && std::all_of(s.begin(), s.end(), [](char c) {
                return (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') || c == '-';
            });
        }
        // RFC 0023's reverse-DNS item type ID (item_types.cpp's reverseDns), with RFC 0052's ban on
        // Oscairn's own oscairn. types. The 128-byte bound is the type manifest's bound.
        bool itemTypeId(const std::string& id)
        {
            if(id.size() > 128 || id.find('.') == std::string::npos || id.starts_with("oscairn.")) return false;
            for(std::size_t at = 0;;)
            {
                const auto end = id.find('.', at);
                const auto word = id.substr(at, end == std::string::npos ? std::string::npos : end - at);
                if(word.empty() || !std::all_of(word.begin(), word.end(), [](char c) {
                    return (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') || c == '-';
                })) return false;
                if(end == std::string::npos) return true;
                at = end + 1;
            }
        }

        // An item-picker (RFC 0052): its id, item type, built-in name, document version and optional
        // stepped-parameter mode filter. The caller owns the set so ids are unique across all layouts.
        Opt itemPicker(V el, const std::string& file, const std::string& here, const std::vector<Control::ParamInfo>& ps,
                       std::set<std::string>& pickerIds)
        {
            std::string id;
            if(auto e = stringMember(el, "id", file, here + "/id", id, 32); e) return e;
            if(!lowerWord(id)) return problem(file, here + "/id", "is not 1 to 32 bytes of lowercase letters, digits and '-'");
            if(pickerIds.find(id) != pickerIds.end()) return problem(file, here + "/id", "uses id \"" + id + "\" twice");
            std::string type;
            if(auto e = stringMember(el, "type", file, here + "/type", type, 128); e) return e;
            if(!itemTypeId(type)) return problem(file, here + "/type", "is not an item type's ID");
            if(detail::member(el, "none"))
            {
                std::string name;
                if(auto e = stringMember(el, "none", file, here + "/none", name, 32); e) return e;
                if(name.empty()) return problem(file, here + "/none", "is not a string of 1 to 32 bytes");
            }
            if(detail::member(el, "maxVersion"))
            {
                long long n = 0;
                if(auto e = wholeMember(el, "maxVersion", file, here, n); e) return e;
                // The draft-5 list call and control-protocol.schema.json bound maxVersion to uint32_t.
                if(n < 0 || n > 0xFFFFFFFFll) return problem(file, here + "/maxVersion", "is not a whole number from 0 to 4294967295");
            }
            if(const V filter = detail::member(el, "filter"))
            {
                if(filter->type != json_type_object) return problem(file, here + "/filter", "is not an object");
                if(auto e = onlyKeys(filter, {"field", "param"}, file, here + "/filter"); e) return e;
                std::string field;
                if(auto e = stringMember(filter, "field", file, here + "/filter", field, 32); e) return e;
                if(!lowerWord(field)) return problem(file, here + "/filter/field", "is not 1 to 32 bytes of lowercase letters, digits and '-'");
                long long param = 0;
                if(auto e = wholeMember(filter, "param", file, here + "/filter", param); e) return e;
                if(param < 0 || param > 0xFFFFFFFFll) return problem(file, here + "/filter/param", "is not a parameter id");
                const auto p = std::find_if(ps.begin(), ps.end(), [&](const Control::ParamInfo& q) { return q.id == uint32_t(param); });
                if(p == ps.end()) return problem(file, here + "/filter/param", "resolves to no parameter with id " + std::to_string(param));
                if(!p->stepped) return problem(file, here + "/filter/param", "names a parameter that is not stepped");
            }
            pickerIds.insert(id);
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
                     std::vector<std::pair<std::string, long long>>& tables, const Grid& grid, bool two, std::set<std::string>& pickerIds)
        {
            if(!list || list->type != json_type_array) return problem(file, path, "is not an array of elements");
            std::vector<const json_value_s*> raw;
            for(auto* e = static_cast<const json_array_s*>(list->payload)->start; e; e = e->next) raw.push_back(e->value);
            // A page proper: learn every table's id and row count first, so a detail's {i} can
            // spell its range wherever the detail comes.
            if(!rows)
                for(std::size_t i = 0; i < raw.size(); ++i)
                {
                    // A selection (format version 2) is a table's row choice without its columns: details, rules and widgets
                    // name either.
                    std::string kind;
                    if(stringMember(raw[i], "element", file, path + "/" + std::to_string(i), kind).has_value() || (kind != "table" && kind != "selection")) continue;
                    std::string id;
                    if(stringMember(raw[i], "id", file, path + "/" + std::to_string(i), id).has_value()) continue; // no detail can point to it
                    const char* key = kind == "table" ? "rows" : "count";
                    const V rv = detail::member(raw[i], key);
                    if(!rv || rv->type != json_type_number) return missing(file, path + "/" + std::to_string(i), key);
                    const long long count = std::strtoll(std::string(static_cast<const json_number_s*>(rv->payload)->number, static_cast<const json_number_s*>(rv->payload)->number_size).c_str(), nullptr, 10);
                    if(count < 1) return problem(file, path + "/" + std::to_string(i), kind == "table" ? "\"rows\" is not a whole number of rows" : "\"count\" is not a whole number from 1 to 64");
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
                    if(kind == "knob" || kind == "slider" || kind == "drawbar" || kind == "switch" || kind == "list" || kind == "stepper") allowed.push_back("parameter");
                    else if(kind == "button") allowed.insert(allowed.end(), {"parameter", "icon"});
                    else if(kind == "range") allowed.insert(allowed.end(), {"parameter", "high", "learn"});
                    else if(kind == "keyboard") {}
                    else if(kind == "label") allowed.push_back("text");
                    else if(kind == "image") allowed.push_back("source");
                    else if(kind == "view") allowed.push_back("name");
                    else if(kind == "table") allowed.insert(allowed.end(), {"rows", "columns"});
                    else if(kind == "detail") allowed.insert(allowed.end(), {"from", "elements"});
                    else if(kind == "item-picker") allowed.insert(allowed.end(), {"type", "none", "maxVersion", "filter"});
                    else if(kind == "widget" && two) allowed.insert(allowed.end(), {"source", "component", "api", "parameters", "knobs", "data", "selection", "fallback"});
                    else if(kind == "selection" && two) allowed.push_back("count");
                    else if(kind == "selection") return problem(file, here, "is a selection, which needs format version 2");
                    else if(kind == "widget") return problem(file, here, "is a widget, which needs format version 2");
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
                else if(kind == "selection")
                {
                    // A selection (RFC 0051, #716): a named choice of one of `count` (1 to 64) on its page, which the host draws
                    // once and its widgets, details and rules share; on a page itself, not in a detail.
                    std::string id;
                    if(auto e = stringMember(el, "id", file, here + "/id", id); e) return e;
                    if(rows) return problem(file, here, "is a selection inside a detail (a selection belongs on its page)");
                    long long count = 0;
                    if(auto e = wholeMember(el, "count", file, here, count); e) return e;
                    if(count < 1 || count > 64) return problem(file, here, "\"count\" is not a whole number from 1 to 64");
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
                        if(auto e = elements(kids, file, here + "/elements", {k}, ps, tables, grid, two, pickerIds); e) return e;
                }
                else
                {
                    if(kind == "knob" || kind == "slider" || kind == "drawbar" || kind == "switch" || kind == "list" || kind == "stepper" || kind == "button")
                    {
                        Ref r;
                        const std::string prPath = here + "/parameter";
                        if(auto e = ref(detail::member(el, "parameter"), file, prPath, r); e) return e;
                        if(auto e = resolve(r, rows, file, prPath, ps); e) return e;
                        if(kind == "stepper" || kind == "button")
                        {
                            const auto* p = resolved(r, rows, ps);
                            if(p && !p->stepped) return problem(file, here, "a " + kind + " needs a whole-number parameter");
                        }
                        if(kind == "button")
                        {
                            // The icons the host draws for a button (core/layout/rust ICONS).
                            static const char* const icons[] = {"power", "edit"};
                            if(const V icon = detail::member(el, "icon"))
                            {
                                std::string name;
                                if(auto e = stringMember(el, "icon", file, here + "/icon", name); e) return e;
                                if(std::none_of(std::begin(icons), std::end(icons), [&](const char* k) { return name == k; }))
                                    return problem(file, here, "names an icon the host does not draw: \"" + name + "\"");
                            }
                        }
                    }
                    else if(kind == "range")
                    {
                        Ref lo, hi;
                        const std::string loPath = here + "/parameter", hiPath = here + "/high";
                        if(auto e = ref(detail::member(el, "parameter"), file, loPath, lo); e) return e;
                        if(auto e = resolve(lo, rows, file, loPath, ps); e) return e;
                        const V high = detail::member(el, "high");
                        if(!high) return missing(file, here, "high");
                        if(auto e = ref(high, file, hiPath, hi); e) return e;
                        if(auto e = resolve(hi, rows, file, hiPath, ps); e) return e;
                        const auto* l = resolved(lo, rows, ps);
                        const auto* h = resolved(hi, rows, ps);
                        if(l && h)
                        {
                            if(l == h) return problem(file, here, "a range's ends are the same parameter");
                            if(kindOf(l->field) != kindOf(h->field)) return problem(file, here, "a range's low and high ends are of different kinds");
                        }
                        if(const V learn = detail::member(el, "learn"); learn && learn->type != json_type_false)
                        {
                            if(learn->type != json_type_true) return problem(file, here + "/learn", "is not true or false");
                            if(l && kindOf(l->field) != 1) return problem(file, here, "\"learn\" needs a range of keys");
                            if(!detail::member(el, "place")) return problem(file, here, "\"learn\" needs a \"place\"");
                        }
                    }
                    else if(kind == "view")
                    {
                        static const char* const known[] = {"fm", "envelope", "keymap", "waveform"};
                        std::string name;
                        if(auto e = stringMember(el, "name", file, here + "/name", name); e) return e;
                        if(std::none_of(std::begin(known), std::end(known), [&](const char* k) { return name == k; }))
                            return problem(file, here, "names a rich view oscairn.ui does not use: \"" + name + "\"");
                    }
                    else if(kind == "widget")
                    {
                        // A widget (format version 2, RFC 0051): its file under its layout folder's widgets/, its
                        // component, API version, place, bound parameters (at most 128), data feeds, the page's selection it
                        // shares and fallback (one control, label or view; required, so a widget never leaves a hole).
                        // oscairn_layout's Walk::widget.
                        std::string source, component;
                        if(auto e = stringMember(el, "source", file, here + "/source", source); e) return e;
                        if(source.size() < 6 || source.compare(source.size() - 6, 6, ".slint") != 0 || layoutWidgetFile({}, source).empty())
                            return problem(file, here + "/source", "is not a .slint file under its layout folder's widgets/");
                        if(auto e = stringMember(el, "component", file, here + "/component", component); e) return e;
                        if(component.empty() || !std::all_of(component.begin(), component.end(), [](unsigned char c) { return std::isalnum(c) || c == '-' || c == '_'; }))
                            return problem(file, here + "/component", "is not a component name");
                        long long api = 0;
                        if(auto e = wholeMember(el, "api", file, here, api); e) return e;
                        if(api < 1 || api > 0xFFFFFFFFll) return problem(file, here + "/api", "is not a widget API version");
                        if(!detail::member(el, "place")) return missing(file, here, "place");
                        long long bound = 0;
                        if(const V params = detail::member(el, "parameters"))
                        {
                            if(params->type != json_type_array) return problem(file, here + "/parameters", "is not an array of parameters");
                            const auto* list = static_cast<const json_array_s*>(params->payload);
                            if(list->length > 128) return problem(file, here + "/parameters", "binds more than 128 parameters");
                            bound = static_cast<long long>(list->length);
                            std::size_t k = 0;
                            for(auto* r = list->start; r; r = r->next, ++k)
                            {
                                Ref ref1;
                                const std::string at = here + "/parameters/" + std::to_string(k);
                                if(auto e = ref(r->value, file, at, ref1); e) return e;
                                if(auto e = resolve(ref1, rows, file, at, ps); e) return e;
                            }
                        }
                        if(const V data = detail::member(el, "data"))
                        {
                            bool names = data->type == json_type_array;
                            for(auto* d = names ? static_cast<const json_array_s*>(data->payload)->start : nullptr; d; d = d->next) names = names && d->value->type == json_type_string;
                            if(!names) return problem(file, here + "/data", "is not an array of feed names");
                        }
                        bool hasSelection = false;
                        std::string selectionName;
                        long long selectionCount = 0;
                        if(detail::member(el, "selection"))
                        {
                            if(auto e = stringMember(el, "selection", file, here + "/selection", selectionName); e) return e;
                            const auto table = std::find_if(tables.begin(), tables.end(), [&](const auto& t) { return t.first == selectionName; });
                            if(table == tables.end())
                                return problem(file, here + "/selection", "points to no selection or table on the page: \"" + selectionName + "\"");
                            hasSelection = true;
                            selectionCount = table->second;
                        }
                        if(const V knobs = detail::member(el, "knobs"))
                        {
                            if(!hasSelection) return problem(file, here + "/knobs", "needs a \"selection\"");
                            if(knobs->type != json_type_array) return problem(file, here + "/knobs", "is not an array of knob parameters");
                            const auto* entries = static_cast<const json_array_s*>(knobs->payload);
                            if(entries->length > 64) return problem(file, here + "/knobs", "has more than 64 entries");
                            if(static_cast<long long>(entries->length) != selectionCount)
                                return problem(file, here + "/knobs", "has " + std::to_string(entries->length) + " entries; selection \"" + selectionName + "\" has " + std::to_string(selectionCount));
                            std::size_t e = 0;
                            for(auto* entry = entries->start; entry; entry = entry->next, ++e)
                            {
                                const std::string at = here + "/knobs/" + std::to_string(e);
                                if(entry->value->type != json_type_array) return problem(file, at, "is not an array of parameter indices");
                                const auto* list = static_cast<const json_array_s*>(entry->value->payload);
                                if(list->length > 128) return problem(file, at, "names more than 128 parameters");
                                std::size_t k = 0;
                                for(auto* v = list->start; v; v = v->next, ++k)
                                {
                                    const std::string ip = at + "/" + std::to_string(k);
                                    if(v->value->type != json_type_number) return problem(file, ip, "is not a whole number");
                                    const auto* num = static_cast<const json_number_s*>(v->value->payload);
                                    const double d = std::strtod(std::string(num->number, num->number_size).c_str(), nullptr);
                                    if(!std::isfinite(d) || std::trunc(d) != d) return problem(file, ip, "is not a whole number");
                                    const long long idx = d >= 9223372036854775808.0 ? LLONG_MAX : d <= -9223372036854775808.0 ? LLONG_MIN : static_cast<long long>(d);
                                    if(d != static_cast<double>(idx)) return problem(file, ip, "is not a whole number");
                                    if(idx < 0 || idx >= bound)
                                        return problem(file, ip, bound == 0 ? "is not a bound parameter index (the widget binds none)" : "is not a bound parameter index (0 to " + std::to_string(bound - 1) + ")");
                                }
                            }
                        }
                        const V fallback = detail::member(el, "fallback");
                        if(!fallback) return missing(file, here, "fallback");
                        const V fk = detail::member(fallback, "element");
                        const std::string fkind = fk && fk->type == json_type_string ? std::string(static_cast<const json_string_s*>(fk->payload)->string, static_cast<const json_string_s*>(fk->payload)->string_size) : "";
                        static const char* const fallbacks[] = {"knob", "slider", "drawbar", "switch", "list", "stepper", "button", "range", "label", "view"};
                        if(std::none_of(std::begin(fallbacks), std::end(fallbacks), [&](const char* k) { return fkind == k; }))
                            return problem(file, here + "/fallback", "is not a control, a label or a view");
                        // Checked as a list of one element, as oscairn_layout does: its path is .../fallback/0.
                        json_array_element_s one{const_cast<json_value_s*>(fallback), nullptr};
                        json_array_s list{&one, 1};
                        json_value_s wrapped{&list, json_type_array};
                        if(auto e = elements(&wrapped, file, here + "/fallback", rows, ps, tables, grid, two, pickerIds); e) return e;
                    }
                    else if(kind == "keyboard")
                    {
                        if(!detail::member(el, "place")) return missing(file, here, "place");
                    }
                    else if(kind == "item-picker")
                    {
                        if(auto e = itemPicker(el, file, here, ps, pickerIds); e) return e;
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

        // A list of pages at `level` (1 to 3, docs/layout-file.md "Pages"): one to 16, each a page of elements or, above
        // the third level, of pages. `depth` is the deepest level found.
        Opt pagesOf(V pages, const std::string& file, const std::string& path, int level, int& depth, const std::vector<Control::ParamInfo>& ps, const Grid& grid, bool nesting, std::set<std::string>& pickerIds)
        {
            if(!pages || pages->type != json_type_array) return problem(file, path, "is missing");
            const auto* list = static_cast<const json_array_s*>(pages->payload);
            if(!list->start) return problem(file, path, "needs at least one page");
            if(list->length > 16) return problem(file, path, "has more than 16 pages");
            depth = std::max(depth, level);
            std::size_t n = 0;
            for(auto* p = list->start; p; p = p->next, ++n)
            {
                const std::string here = path + "/" + std::to_string(n);
                if(!p->value || p->value->type != json_type_object) return problem(file, here, "is not a page object");
                if(auto e = onlyKeys(p->value, {"id", "title", "elements", "pages"}, file, here); e) return e;
                const V kids = detail::member(p->value, "pages");
                const V els = detail::member(p->value, "elements");
                if(kids && els) return problem(file, here, "has both \"elements\" and \"pages\"");
                if(kids)
                {
                    if(!nesting) return problem(file, here + "/pages", "needs format version 2");
                    if(level == 3) return problem(file, here + "/pages", "is a fourth level of pages (three at most)");
                    if(auto e = pagesOf(kids, file, here + "/pages", level + 1, depth, ps, grid, nesting, pickerIds); e) return e;
                    continue;
                }
                std::vector<std::pair<std::string, long long>> tables; // this page's tables, for its details
                if(!els || els->type != json_type_array) return problem(file, here + "/elements", "is missing");
                if(auto e = elements(els, file, here + "/elements", {}, ps, tables, grid, nesting, pickerIds); e) return e;
            }
            return {};
        }

        // The first object in `v` (in document order, an object before what it holds) with a key given twice: its path
        // and the key. oscairn_layout's `twice` is the same walk.
        std::optional<std::pair<std::string, std::string>> twice(V v, const std::string& path)
        {
            if(v->type == json_type_object)
            {
                const auto* o = static_cast<const json_object_s*>(v->payload);
                for(auto* m = o->start; m; m = m->next)
                    for(auto* e = o->start; e != m; e = e->next)
                        if(e->name->string_size == m->name->string_size && std::memcmp(e->name->string, m->name->string, m->name->string_size) == 0)
                            return std::make_pair(path, std::string(m->name->string, m->name->string_size));
                for(auto* m = o->start; m; m = m->next)
                    if(auto t = twice(m->value, path + "/" + std::string(m->name->string, m->name->string_size)); t) return t;
            }
            else if(v->type == json_type_array)
            {
                std::size_t i = 0;
                for(auto* e = static_cast<const json_array_s*>(v->payload)->start; e; e = e->next, ++i)
                    if(auto t = twice(e->value, path + "/" + std::to_string(i)); t) return t;
            }
            return {};
        }

        // The `tabs` block: at most three levels, each with an optional placement of the five; its level count.
        Opt tabsBlock(V tabs, const std::string& file, std::size_t& count)
        {
            if(tabs->type != json_type_object) return problem(file, "/tabs", "is not an object");
            if(auto e = onlyKeys(tabs, {"levels"}, file, "/tabs"); e) return e;
            const V levels = detail::member(tabs, "levels");
            if(!levels) return {};
            if(levels->type != json_type_array) return problem(file, "/tabs/levels", "is not an array");
            count = 0;
            for(auto* l = static_cast<const json_array_s*>(levels->payload)->start; l; l = l->next, ++count)
            {
                const std::string here = "/tabs/levels/" + std::to_string(count);
                if(l->value->type != json_type_object) return problem(file, here, "is not an object");
                if(auto e = onlyKeys(l->value, {"placement"}, file, here); e) return e;
                if(!detail::member(l->value, "placement")) continue;
                std::string place;
                if(auto e = stringMember(l->value, "placement", file, here, place); e) return e;
                static const char* const places[] = {"top", "bottom", "left", "right", "host"};
                if(std::none_of(std::begin(places), std::end(places), [&](const char* k) { return place == k; }))
                    return problem(file, here + "/placement", "is not top, bottom, left, right or host: \"" + place + "\"");
            }
            if(count > 3) return problem(file, "/tabs/levels", "has more than three levels");
            return {};
        }
    }

    static std::string layoutErrorImpl(const std::string& text, const std::string& file, const std::vector<Control::ParamInfo>& parameters, std::set<std::string>& pickerIds)
    {
        const auto fail = [&](const std::string& path, const std::string& what) { return file + path + " " + what; };
        if(const auto e = detail::jsonPreflight(text, 40); !e.empty()) return fail("", "is not valid JSON: " + std::string(e));
        const std::unique_ptr<json_value_s, decltype(&std::free)> doc{json_parse(text.data(), text.size()), &std::free};
        if(!doc) return fail("", "is not valid JSON");
        const V root = doc.get();
        if(!root || root->type != json_type_object) return fail("", "is not a JSON object");
        // A key given twice is refused: readers that take the first and readers that take the last would see different
        // files (the widget check and the shell, #722).
        if(auto e = twice(root, ""); e) return file + e->first + " has \"" + e->second + "\" twice";
        if(auto e = onlyKeys(root, {"format", "version", "screen", "name", "logo", "palette", "tabs", "pages"}, file, ""); e) return *e;
        std::string f;
        if(auto e = stringMember(root, "format", file, "", f); e) return *e;
        if(f != "oscairn.layout") return fail("", "is not an oscairn.layout file (its \"format\" is not \"oscairn.layout\")");
        const V version = detail::member(root, "version");
        const std::string v = version && version->type == json_type_number ? std::string(static_cast<const json_number_s*>(version->payload)->number, static_cast<const json_number_s*>(version->payload)->number_size) : "";
        if(v != "1" && v != "2") return fail("", "is not oscairn.layout version 1 or 2");
        const bool two = v == "2"; // version 2 (RFC 0051) adds nested pages and the tabs block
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
        std::size_t levels = 0;
        if(const V tabs = detail::member(root, "tabs"))
        {
            if(!two) return fail("/tabs", "needs format version 2");
            if(auto e = tabsBlock(tabs, file, levels); e) return *e;
        }
        int depth = 0;
        if(auto e = pagesOf(detail::member(root, "pages"), file, "/pages", 1, depth, parameters, grid, two, pickerIds); e) return *e;
        if(levels > std::size_t(depth)) return fail("/tabs/levels", "has " + std::to_string(levels) + " levels; the pages have " + std::to_string(depth));
        return {};
    }

    std::string layoutError(const std::string& text, const std::string& file, const std::vector<Control::ParamInfo>& parameters)
    {
        std::set<std::string> pickerIds;
        return layoutErrorImpl(text, file, parameters, pickerIds);
    }

    std::string layoutError(const std::string& text, const std::string& file, const std::vector<Control::ParamInfo>& parameters, std::set<std::string>& pickerIds)
    {
        auto next = pickerIds;
        const auto error = layoutErrorImpl(text, file, parameters, next);
        if(error.empty()) pickerIds.swap(next);
        return error;
    }

    namespace
    {
        // One path part every platform reads the same: not empty, no '\\', ':' or NUL, not ending
        // in a dot or a space (Windows drops them), not a Windows device name (con, nul.txt, COM1).
        // oscairn_layout's plain_name.
        bool plainName(const std::string& p)
        {
            static const char* const devices[] = {"con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9",
                                                  "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9"};
            std::string stem = p.substr(0, p.find('.'));
            while(!stem.empty() && stem.back() == ' ') stem.pop_back();
            for(auto& c : stem) if(c >= 'A' && c <= 'Z') c = char(c - 'A' + 'a');
            return !p.empty() && p.find_first_of(std::string("\\:\0", 3)) == std::string::npos && p.back() != '.' && p.back() != ' ' &&
                   std::none_of(std::begin(devices), std::end(devices), [&](const char* d) { return stem == d; });
        }
        bool sameIgnoringCase(const std::string& a, const std::string& b)
        {
            return a.size() == b.size() && std::equal(a.begin(), a.end(), b.begin(), [](char x, char y) { return std::tolower((unsigned char)x) == std::tolower((unsigned char)y); });
        }
    }

    bool layoutNamesAlike(const std::string& a, const std::string& b) { return sameIgnoringCase(a, b); }

    bool layoutFolderName(const std::string& id)
    {
        const auto allowed = [](unsigned char c) { return (c >= '0' && c <= '9') || (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || c == '.' || c == '-' || c == '_'; };
        return !sameIgnoringCase(id, "widgets") && !id.empty() && id.size() <= 128 && std::all_of(id.begin(), id.end(), allowed) && plainName(id);
    }

    std::filesystem::path layoutFolder(const std::filesystem::path& build, const std::string& id)
    {
        std::error_code e;
        std::filesystem::path layouts;
        if(std::filesystem::is_directory(build, e))
        {
            const auto inside = build / "Layouts";
            const auto beside = build.parent_path() / "Layouts";
            std::error_code ie, be;
            const bool hasInside = std::filesystem::exists(std::filesystem::symlink_status(inside, ie));
            const bool hasBeside = !hasInside && !build.parent_path().empty() && std::filesystem::exists(std::filesystem::symlink_status(beside, be));
            layouts = hasBeside ? beside : inside;
        }
        else layouts = build.parent_path() / "Layouts";
        if(!layoutFolderName(id)) return layouts;
        // By the name as listed, so a case-insensitive file system matches as a device's does, and never through a link.
        for(std::filesystem::directory_iterator it(layouts, e), end; !e && it != end; it.increment(e))
            if(it->path().filename().string() == id && it->symlink_status(e).type() == std::filesystem::file_type::directory) return layouts / id;
        return layouts;
    }

    std::filesystem::path layoutWidgetFile(const std::filesystem::path& folder, const std::string& source)
    {
        std::vector<std::string> parts{""};
        for(const char c : source) if(c == '/') parts.emplace_back(); else parts.back() += c;
        if(parts.size() < 2 || parts.front() != "widgets" || !std::all_of(parts.begin(), parts.end(), plainName)) return {};
        return folder / std::filesystem::path(source);
    }
}

namespace oscairn
{
    namespace
    {
        bool pickerWord(const std::string& s) { return !s.empty() && s.size() <= 32 && std::all_of(s.begin(), s.end(), [](char c) { return (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') || c == '-'; }); }
        bool pickerType(const std::string& id)
        {
            if(id.size() > 128 || id.find('.') == std::string::npos || id.rfind("oscairn.", 0) == 0) return false;
            size_t at = 0;
            for(;;)
            {
                const auto end = id.find('.', at);
                const auto word = id.substr(at, end == std::string::npos ? std::string::npos : end - at);
                if(word.empty() || !std::all_of(word.begin(), word.end(), [](char c) { return (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') || c == '-'; })) return false;
                if(end == std::string::npos) return true;
                at = end + 1;
            }
        }
        std::optional<std::string> pickerText(const json_value_s* v)
        {
            if(!v || v->type != json_type_string) return std::nullopt;
            const auto* s = static_cast<const json_string_s*>(v->payload);
            return std::string(s->string, s->string_size);
        }
        std::optional<uint32_t> pickerWhole(const json_value_s* v)
        {
            if(!v || v->type != json_type_number) return std::nullopt;
            const auto* n = static_cast<const json_number_s*>(v->payload);
            const std::string text(n->number, n->number_size);
            char* end = nullptr;
            const double d = std::strtod(text.c_str(), &end);
            if(end != text.c_str() + text.size() || !(d >= 0) || d > double(UINT32_MAX) || std::floor(d) != d) return std::nullopt;
            return uint32_t(d);
        }
        // An item-picker element as the layout check passes it, or nothing.
        std::optional<LayoutPicker> pickerOf(const json_value_s* el)
        {
            LayoutPicker p;
            const auto id = pickerText(detail::member(el, "id")), type = pickerText(detail::member(el, "type"));
            if(!id || !pickerWord(*id) || !type || !pickerType(*type)) return std::nullopt;
            p.id = *id; p.type = *type;
            if(const auto* none = detail::member(el, "none"))
            {
                const auto n = pickerText(none);
                if(!n || n->empty() || n->size() > 32) return std::nullopt;
                p.none = *n;
            }
            if(const auto* label = detail::member(el, "label"))
            {
                const auto l = pickerText(label);
                if(!l) return std::nullopt;
                p.label = *l;
            }
            if(const auto* v = detail::member(el, "maxVersion"))
            {
                const auto m = pickerWhole(v);
                if(!m) return std::nullopt;
                p.maxVersion = *m;
            }
            if(const auto* f = detail::member(el, "filter"))
            {
                if(f->type != json_type_object) return std::nullopt;
                const auto field = pickerText(detail::member(f, "field"));
                const auto param = pickerWhole(detail::member(f, "param"));
                if(!field || !pickerWord(*field) || !param) return std::nullopt;
                p.field = *field; p.param = *param;
            }
            return p;
        }
        void collectPickers(const json_value_s* v, std::vector<LayoutPicker>& out)
        {
            if(!v || out.size() >= 64) return;
            if(v->type == json_type_array)
                for(auto* e = static_cast<const json_array_s*>(v->payload)->start; e; e = e->next) collectPickers(e->value, out);
            if(v->type != json_type_object) return;
            if(const auto element = pickerText(detail::member(v, "element")); element && *element == "item-picker")
            {
                if(const auto p = pickerOf(v); p && std::none_of(out.begin(), out.end(), [&](const LayoutPicker& x) { return x.id == p->id; })) out.push_back(*p);
                return;
            }
            for(auto* m = static_cast<const json_object_s*>(v->payload)->start; m; m = m->next) collectPickers(m->value, out);
        }
    }

    std::vector<LayoutPicker> layoutPickers(const std::filesystem::path& build, const std::string& id)
    {
        namespace fs = std::filesystem;
        std::vector<LayoutPicker> out;
        if(build.empty()) return out;
        const auto folder = layoutFolder(build, id);
        std::error_code e;
        std::vector<fs::path> files;
        for(fs::directory_iterator it(folder, e), end; !e && it != end; it.increment(e))
            if(it->symlink_status(e).type() == fs::file_type::regular && it->path().extension() == ".json") files.push_back(it->path());
        std::sort(files.begin(), files.end(), [](const fs::path& a, const fs::path& b) { return a.filename().string() < b.filename().string(); });
        if(files.size() > 64) files.resize(64); // a plugin's layouts are a few screen modes
        for(const auto& file : files)
        {
            if(out.size() >= 64) break;
            std::error_code se;
            const auto size = fs::file_size(file, se);
            if(se || size > 1024 * 1024) continue;
            std::ifstream in(file, std::ios::binary);
            std::string text((std::istreambuf_iterator<char>(in)), std::istreambuf_iterator<char>());
            if(!in.good() && !in.eof()) continue;
            if(!detail::jsonPreflight(text, 64).empty()) continue;
            const std::unique_ptr<json_value_s, decltype(&std::free)> doc{json_parse(text.data(), text.size()), &std::free};
            collectPickers(doc.get(), out);
        }
        return out;
    }
}
