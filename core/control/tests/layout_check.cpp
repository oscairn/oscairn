// SPDX-License-Identifier: AGPL-3.0-or-later
//
// RFC 0048's layout files (docs/layout-file.md, schema docs/layout-file.schema.json): the layout
// format's validation, the reference of what the plugin check refuses at install. A plugin's layout
// files are versioned JSON, one per screen mode, validated against the schema and the plugin's real
// parameters: every element, every rich view name, every screen mode, and every parameter reference
// (a binding, a table's rows, a detail's bindings, a visibility rule's condition) must resolve. This
// test checks the validator `layoutError` directly with an FM-like parameter set: a valid layout
// passes, and each kind of error is refused with its exact message.
#include "oscairn/layout.h"
#include <algorithm>
#include <chrono>
#include <cstdio>
#include <filesystem>
#include <fstream>
#include <string>
#include <vector>

using namespace oscairn;

namespace
{
    int failures = 0;
    void check(bool ok, const std::string& what) { if(!ok) { std::fprintf(stderr, "FAIL: %s\n", what.c_str()); ++failures; } }

    // oscairn.ui's fields (core/clap-ext/include/oscairn-clap/ui.h), as the layout's "field" names.
    constexpr uint32_t F_ATTACK = 2, F_OPERATOR_LEVEL = 98, F_RATIO = 99, F_ALGORITHM = 96;
    // The key and velocity map fields (ui.h): a range pairs two of one kind.
    constexpr uint32_t F_KEY_LOW = 64, F_KEY_HIGH = 65, F_VELOCITY_LOW = 66, F_VELOCITY_HIGH = 67;

    Control::ParamInfo param(uint32_t id, const char* module, uint32_t field, uint32_t index)
    {
        Control::ParamInfo p;
        p.id = id; p.module = module; p.field = field; p.index = index;
        return p;
    }
    // An FM-like plugin: "Algorithm" on the module "Algorithm", each operator's Level, Ratio and
    // envelope on "OP1".."OP8", and a plain "Output" on "Master".
    std::vector<Control::ParamInfo> fms()
    {
        std::vector<Control::ParamInfo> ps;
        uint32_t id = 1;
        ps.push_back(param(id++, "Algorithm", F_ALGORITHM, 0));
        for(uint32_t op = 1; op <= 8; ++op)
        {
            const std::string module = "OP" + std::to_string(op);
            ps.push_back(param(id++, module.c_str(), F_OPERATOR_LEVEL, op));
            ps.push_back(param(id++, module.c_str(), F_RATIO, op));
            ps.push_back(param(id++, module.c_str(), F_ATTACK, op));
        }
        ps.push_back(param(id++, "Master", 0, 0));
        return ps;
    }

    std::string layout(const std::string& element)
    {
        return R"({"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":960,"height":560}})"""
               + std::string(R"(,"pages":[{"id":"patch","title":"Patch","elements":[)") + element + R"(]}]})";
    }
    std::string ref(const char* module, const char* field, const char* index)
    {
        return std::string(R"({"module":")") + module + R"(","field":")" + field + R"(","index":)" + index + "}";
    }
    std::string knob(const char* module, const char* field, const char* index)
    {
        return std::string(R"({"element":"knob","label":"K","parameter":)") + ref(module, field, index) + "}";
    }
}

int main()
{
    const auto ps = fms();
    // A valid layout: every element the format has, over the plugin's real modules — an FM operator
    // view, a table with one row per operator (bound by module path, field and index, "{i}" naming
    // the operator), a detail driven by the selected row, a label, an image, and a visibility rule.
    const std::string valid = R"({"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":960,"height":560},"grid":{"columns":12,"rows":8}},)"
        R"("logo":"ui/fm.png","palette":{"accent":"#d2e026"},)"
        R"("pages":[{"id":"patch","title":"Patch","elements":[)"
        R"({"element":"view","label":"Algorithm","name":"fm"},)"
        R"({"element":"knob","label":"Output","parameter":{"module":"Master","field":"","index":0},)"
        R"("visible":{"parameter":{"module":"Master","field":"","index":0},"value":1}},)"
        R"({"element":"label","label":"Output is sent to the main port","text":"Output is sent to the main port"},)"
        R"({"element":"image","label":"logo","source":"ui/fm.png"})"
        R"(]},{"id":"operators","title":"Operators","elements":[)"
        R"({"element":"table","id":"ops","label":"Operators","rows":8,"place":{"x":0,"y":0,"w":6,"h":8},)"
        R"("columns":[{"label":"Level","parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}},)"
        R"({"label":"Ratio","parameter":{"module":"OP{i}","field":"ratio","index":"{i}"}}]},)"
        R"({"element":"detail","id":"op-detail","label":"Selected operator","from":"ops","place":{"x":6,"y":0,"w":6,"h":8},)"
        R"("visible":{"table":"ops","rows":[1,2,3,4,5,6]},"elements":[)"
        R"({"element":"slider","label":"Level","parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}},)"
        R"({"element":"drawbar","label":"Level","parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}},)"
        R"({"element":"switch","label":"Attack","parameter":{"module":"OP{i}","field":"attack","index":"{i}"}}]})"
        R"(]}]})";
    const std::string good = layoutError(valid, "panel.json", ps);
    check(good.empty(), "a valid layout passes" + (good.empty() ? "" : ": " + good));

    // A stepper and a range (#531): a whole-number value between minus and plus, and one lane for a
    // parameter pair. The check knows the plugin's parameters, so it refuses a stepper on a value that
    // is not whole, a range with one end, the same parameter twice, and ends of different kinds.
    {
        auto part = ps;
        Control::ParamInfo transpose = param(200, "Part", 0, 0);
        transpose.name = "Transpose"; transpose.minimum = -48; transpose.maximum = 48; transpose.stepped = true;
        part.push_back(transpose);
        part.push_back(param(201, "Part", F_KEY_LOW, 1));
        part.push_back(param(202, "Part", F_KEY_HIGH, 1));
        part.push_back(param(203, "Part", F_VELOCITY_LOW, 1));
        part.push_back(param(204, "Part", F_VELOCITY_HIGH, 1));
        const auto err = [&](const std::string& element) { return layoutError(layout(element), "widgets.json", part); };
        const std::string keys = ref("Part", "keyLow", "1"), velocities = ref("Part", "velocityLow", "1");
        const std::string highKey = ref("Part", "keyHigh", "1"), highVelocity = ref("Part", "velocityHigh", "1");
        check(err(R"({"element":"stepper","label":"Transpose","parameter":{"module":"Part","field":"","index":0}})").empty(),
              "a stepper on a whole-number parameter passes");
        check(err(R"({"element":"range","label":"Keys","parameter":)" + keys + R"(,"high":)" + highKey + "}").empty(),
              "a key range passes");
        check(err(R"({"element":"range","label":"Velocity","parameter":)" + velocities + R"(,"high":)" + highVelocity + "}").empty(),
              "a velocity range passes");
        check(err(R"({"element":"stepper","label":"T"})").find("parameter reference is not an object") != std::string::npos,
              "a stepper without a parameter is refused");
        check(err(R"({"element":"stepper","label":"T","parameter":)" + ref("Master", "", "0") + "}").find("a stepper needs a whole-number parameter") != std::string::npos,
              "a stepper on a continuous parameter is refused");
        check(err(R"({"element":"range","label":"Keys","parameter":)" + keys + "}").find("needs a \"high\"") != std::string::npos,
              "a range without its high end is refused");
        check(err(R"({"element":"range","parameter":)" + keys + R"(,"high":)" + velocities + "}").find("a range's low and high ends are of different kinds") != std::string::npos,
              "a range of a key and a velocity is refused");
        check(err(R"({"element":"range","parameter":)" + keys + R"(,"high":)" + keys + "}").find("a range's ends are the same parameter") != std::string::npos,
              "a range with one parameter at both ends is refused");
        check(err(R"({"element":"range","parameter":)" + keys + R"(,"high":)" + highKey + R"(,"low":)" + keys + "}").find("is a field the format does not define for a range") != std::string::npos,
              "a range's field the format does not define is refused");
        // Learn at each end of a key range, and the keys drawn (#531).
        const std::string keyRange = R"({"element":"range","parameter":)" + keys + R"(,"high":)" + highKey, at = R"(,"place":{"x":0,"y":0,"w":4,"h":1})";
        check(err(keyRange + at + R"(,"learn":true})").empty(), "a key range with learn passes");
        check(err(keyRange + R"(,"learn":false})").empty(), "learn false needs no place");
        check(err(keyRange + R"(,"learn":true})").find("\"learn\" needs a \"place\"") != std::string::npos, "learn without a place is refused");
        check(err(keyRange + at + R"(,"learn":1})").find("is not true or false") != std::string::npos, "learn that is no yes or no is refused");
        check(err(R"({"element":"range","parameter":)" + velocities + R"(,"high":)" + highVelocity + at + R"(,"learn":true})").find("\"learn\" needs a range of keys") != std::string::npos,
              "learn on a velocity range is refused");
        check(err(R"({"element":"keyboard")" + at + "}").empty(), "a keyboard passes");
        check(err(R"({"element":"keyboard","parameter":)" + keys + "}").find("is a field the format does not define for a keyboard") != std::string::npos,
              "a keyboard takes no parameter");
        check(err(R"({"element":"keyboard"})").find("needs a \"place\"") != std::string::npos, "a keyboard without a place is refused");
        // A button (#531): a whole-number parameter as one button, with an icon the host draws.
        check(err(R"({"element":"button","label":"","icon":"power","parameter":{"module":"Part","field":"","index":0}})").empty(),
              "a button on a whole-number parameter, with an icon, passes");
        check(err(R"({"element":"button","parameter":)" + ref("Master", "", "0") + "}").find("a button needs a whole-number parameter") != std::string::npos,
              "a button on a continuous parameter is refused");
        check(err(R"({"element":"button","icon":"star","parameter":{"module":"Part","field":"","index":0}})").find("names an icon the host does not draw: \"star\"") != std::string::npos,
              "a button's icon the host does not draw is refused");
        check(err(R"({"element":"switch","icon":"power","parameter":{"module":"Part","field":"","index":0}})").find("is a field the format does not define for a switch") != std::string::npos,
              "an icon on another element is refused");
    }

    // The host's own layout file of the PART page (#531, ui/layouts/part.json) passes the same check. Its ids are
    // checked against the parameters the UI gives that page (ui/src/part/page.rs) by the UI's own test
    // (`the_part_layout_file_reads_against_the_page_parameters`), so no copy of them is kept here: every id the file
    // may name is a whole-number parameter of the module "Part", and the key and velocity ranges are zone 1's fields.
    {
        std::vector<Control::ParamInfo> part;
        const auto add = [&](uint32_t id, uint32_t field = 0, uint32_t index = 0) {
            Control::ParamInfo p = param(id, "Part", field, index);
            p.name = "P" + std::to_string(id);
            p.stepped = true;
            part.push_back(p);
        };
        for(uint32_t id = 1; id < 100; ++id)
            if(id < 8 || id > 11) add(id);
        // Zone n's range (ui/src/part/page.rs ZONE): its keys, its velocities and whether it shows.
        for(uint32_t n = 1; n <= 8; ++n)
        {
            const uint32_t at = 100 + 10 * n;
            add(at, F_KEY_LOW, n + 1); add(at + 1, F_KEY_HIGH, n + 1); add(at + 2, F_VELOCITY_LOW, n + 1); add(at + 3, F_VELOCITY_HIGH, n + 1);
            add(at + 4);
        }
        add(8, F_KEY_LOW, 1); add(9, F_KEY_HIGH, 1); add(10, F_VELOCITY_LOW, 1); add(11, F_VELOCITY_HIGH, 1);
        std::FILE* in = std::fopen(OSCAIRN_PART_LAYOUT, "rb");
        std::string text;
        if(in) { char buf[4096]; std::size_t n; while((n = std::fread(buf, 1, sizeof buf, in)) > 0) text.append(buf, n); std::fclose(in); }
        check(!text.empty(), std::string("the PART page's layout file reads: ") + OSCAIRN_PART_LAYOUT);
        const std::string e = layoutError(text, "part.json", part);
        check(e.empty(), "the PART page's layout file passes the check" + (e.empty() ? "" : ": " + e));
    }

    // Each kind of error is refused, naming the file, the JSON path and the problem.
    const auto expect = [&](const std::string& text, const char* file, const char* sub) {
        const std::string e = layoutError(text, file, ps);
        check(!e.empty() && e.find(sub) != std::string::npos,
              std::string("refused for \"") + sub + "\" (got: " + (e.empty() ? "no error" : e) + ")");
    };
    // Schema: wrong version, an element type the format does not know.
    expect(R"({"format":"oscairn.layout","version":3,"screen":{"mode":"full","min":{"width":1,"height":1}},"pages":[]})", "v3.json", "is not oscairn.layout version 1 or 2");
    expect(layout(R"({"element":"dial","parameter":"{\"module\":\"Algorithm\",\"index\":0}"})"), "b.json", "does not know: \"dial\"");
    // Schema: a screen mode the RFC does not define, a field oscairn.ui does not have.
    expect(R"({"format":"oscairn.layout","version":1,"screen":{"mode":"wide","min":{"width":1,"height":1}},"pages":[]})", "m.json", "does not define: \"wide\"");
    expect(layout(knob("OP1", "banana", "1")), "f.json", "is not an oscairn.ui field");
    // A parameter reference that does not resolve: a module no parameter is in, or an index the
    // module does not have (with its operator's field and index).
    expect(layout(knob("OP9", "operatorLevel", "1")), "mod.json", "resolves to no parameter");
    expect(layout(knob("OP1", "operatorLevel", "2")), "idx.json", "resolves to no parameter");
    // Two plain parameters in one module: a reference by module/field/index is ambiguous and refused,
    // naming both candidates; {"id": N} picks one, and an id the plugin lacks (or mixed with module) is refused.
    {
        auto two = ps;
        Control::ParamInfo a = param(90, "Pair", 0, 0), b = param(91, "Pair", 0, 0);
        a.name = "Left"; b.name = "Right";
        two.push_back(a); two.push_back(b);
        const auto err = [&](const std::string& element) { return layoutError(layout(element), "amb.json", two); };
        const std::string amb = err(knob("Pair", "", "0"));
        check(amb.find("matches 2 parameters") != std::string::npos && amb.find("\"Left\" (id 90)") != std::string::npos
              && amb.find("\"Right\" (id 91)") != std::string::npos, "an ambiguous reference names its candidates (got: " + amb + ")");
        check(err(R"({"element":"knob","label":"K","parameter":{"id":91}})").empty(), "a reference by id passes");
        const std::string no = err(R"({"element":"knob","label":"K","parameter":{"id":5000}})");
        check(no.find("resolves to no parameter with id 5000") != std::string::npos, "an unknown id is refused (got: " + no + ")");
        const std::string mix = err(R"({"element":"knob","label":"K","parameter":{"id":91,"module":"Pair"}})");
        check(mix.find("/module is a field the format does not define") != std::string::npos, "id with module is refused (got: " + mix + ")");
    }
    // The table's rows: a column whose {i} misses one operator is refused (here OP5 is missing).
    {
        auto many = fms();
        many.erase(std::remove_if(many.begin(), many.end(), [](const Control::ParamInfo& p) { return p.module == "OP5"; }), many.end());
        const std::string t = R"({"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":1,"height":1}},)"
            R"("pages":[{"id":"ops","title":"Ops","elements":[)"
            R"({"element":"table","id":"t","label":"T","rows":8,"columns":[{"label":"L","parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}}]}]}]})";
        const std::string e = layoutError(t, "row.json", many);
        check(!e.empty() && e.find("resolves to no parameter") != std::string::npos, "a table whose row misses an operator is refused (got: " + (e.empty() ? "no error" : e) + ")");
    }
    // A rich view oscairn.ui does not use.
    expect(layout(R"({"element":"view","name":"keyMap"})"), "v.json", "does not use: \"keyMap\"");
    // A detail that points to no table on the page.
    expect(layout(R"({"element":"detail","from":"none","elements":[{"element":"label","label":"x"}]})"), "d.json", "points to no table on the page");
    // A knob without the parameter a control element needs.
    expect(layout(R"({"element":"knob","label":"X"})"), "k.json", "parameter reference is not an object");
    expect(layout(R"({"element":"drawbar","label":"16'"})"), "db.json", "parameter reference is not an object");
    // A table with no columns.
    expect(R"({"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":1,"height":1}},)"
        R"("pages":[{"id":"ops","title":"Ops","elements":[{"element":"table","id":"t","rows":8}]}]})", "c.json", "needs a \"columns\"");
    // Strict: a field the format does not define is refused, at the root, in an element, in a
    // parameter reference and in a page (a visibility rule belongs on an element, not a page).
    const std::string head = R"({"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":1,"height":1}},)";
    // A table's rows is a whole number of one or more: a fraction is refused (the schema says an
    // integer, and the format a whole number).
    expect(head + R"("pages":[{"elements":[{"element":"table","id":"t","rows":2.5,"columns":[{"parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}}]}]}]})", "tr.json", "is not a whole number");
    expect(R"({"format":"oscairn.layout","version":1,"colour":"red","screen":{"mode":"full","min":{"width":1,"height":1}},"pages":[]})", "r.json", "/colour is a field the format does not define");
    expect(layout(R"({"element":"label","txt":"x"})"), "e.json", "/pages/0/elements/0/txt is a field the format does not define for a label");
    expect(layout(R"({"element":"knob","parameter":{"module":"Master","field":"","index":0,"extra":1}})"), "p.json", "/extra is a field the format does not define");
    expect(head + R"("pages":[{"elements":[{"element":"label"}],"visible":{"table":"t","rows":[1]}}]})", "pg.json", "/pages/0/visible is a field the format does not define");
    // Placement: outside the grid, and not whole cells.
    expect(layout(R"({"element":"label","place":{"x":10,"y":0,"w":4,"h":1}})"), "pl.json", "does not fit the screen's grid (12 by 8 cells)");
    expect(layout(R"({"element":"label","place":{"x":0,"y":0,"w":0,"h":1}})"), "pl0.json", "needs x and y of zero or more");
    // Visibility by a table's selected row: a table the page lacks, and a row it lacks.
    expect(layout(R"({"element":"label","visible":{"table":"none","rows":[1]}})"), "vs.json", "points to no table on the page");
    expect(head + R"("pages":[{"elements":[{"element":"table","id":"t","rows":2,"columns":[{"parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}}]},)"
        R"({"element":"label","visible":{"table":"t","rows":[3]}}]}]})", "vr.json", "is not a row of table \"t\" (1 to 2)");
    // A table inside a detail (a detail's elements are elements of any kind) still needs its rows:
    // the check refuses it by name, and does not read a missing "rows" as a table of no rows.
    expect(head + R"("pages":[{"elements":[{"element":"table","id":"t","rows":2,"columns":[{"parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}}]},)"
        R"({"element":"detail","from":"t","elements":[{"element":"table","id":"n","columns":[{"parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}}]}]}]}]})", "nt.json", "needs a \"rows\"");
    // The tabs block and nested pages (RFC 0051 step 3, #623; format version 2): up to three levels of pages, 16 entries
    // each, a placement per level of the five. A file that uses them passes; each rule broken is refused by name.
    {
        const std::string head = R"({"format":"oscairn.layout","version":2,"screen":{"mode":"full","min":{"width":1,"height":1}},)";
        const std::string v1 = R"({"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":1,"height":1}},)";
        const std::string k = knob("Master", "", "0");
        const auto leaf = [&](const char* id) { return std::string(R"({"id":")") + id + R"(","title":")" + id + R"(","elements":[)" + k + "]}"; };
        const auto file = [&](const std::string& tabs, const std::string& pages) { return head + (tabs.empty() ? "" : R"("tabs":)" + tabs + ",") + R"("pages":)" + pages + "}"; };
        const std::string three = "[" + leaf("a") + R"(,{"id":"b","title":"b","pages":[)" + leaf("b1") + R"(,{"id":"b2","title":"b2","pages":[)" + leaf("x") + "," + leaf("y") + "]}]}]";
        const std::string places = R"({"levels":[{"placement":"left"},{"placement":"bottom"},{"placement":"host"}]})";
        const std::string e = layoutError(file(places, three), "nest.json", ps);
        check(e.empty(), "three levels of pages with their own placements pass" + (e.empty() ? "" : ": " + e));
        check(layoutError(file(R"({"levels":[{}]})", three), "nest.json", ps).empty(), "a level without a placement is the host's");
        check(layoutError(file(R"({})", "[" + leaf("a") + "]"), "nest.json", ps).empty(), "an empty tabs block passes");
        expect(file(R"({"levels":[{"placement":"middle"}]})", three), "pl.json", "/tabs/levels/0/placement is not top, bottom, left, right or host: \"middle\"");
        expect(file(R"({"levels":[{"placement":"top"},{"placement":"top"}]})", "[" + leaf("a") + "]"), "lv.json", "/tabs/levels has 2 levels; the pages have 1");
        expect(file(R"({"levels":[{},{},{},{}]})", three), "l4.json", "/tabs/levels has more than three levels");
        expect(file(R"({"levels":[{"look":"round"}]})", three), "lk.json", "/tabs/levels/0/look is a field the format does not define");
        expect(file(R"({"style":"x"})", three), "ts.json", "/tabs/style is a field the format does not define");
        expect(file("", R"([{"id":"a","elements":[)" + k + R"(],"pages":[)" + leaf("b") + "]}]"), "both.json", "/pages/0 has both \"elements\" and \"pages\"");
        expect(file("", R"([{"id":"a","pages":[{"id":"b","pages":[{"id":"c","pages":[)" + leaf("d") + "]}]}]}]"), "deep.json", "/pages/0/pages/0/pages/0/pages is a fourth level of pages (three at most)");
        std::string many = "[";
        for(int i = 0; i < 17; ++i) many += (i ? "," : "") + leaf("p");
        expect(file("", R"([{"id":"a","pages":)" + many + "]}]"), "many.json", "/pages/0/pages has more than 16 pages");
        expect(file("", many + "]"), "many1.json", "/pages has more than 16 pages");
        expect(file("", R"([{"id":"a","pages":[]}])"), "none.json", "/pages/0/pages needs at least one page");
        expect(file("", R"([{"id":"a","pages":[{"id":"b","elements":[{"element":"knob","label":"K","parameter":{"module":"OP9","field":"operatorLevel","index":1}}]}]}])"), "inner.json", "/pages/0/pages/0/elements/0/parameter resolves to no parameter");
        // Version 1 has neither; its files of elements still pass.
        expect(v1 + R"("tabs":{},"pages":[)" + leaf("a") + "]}", "v1t.json", "/tabs needs format version 2");
        expect(v1 + R"("pages":[{"id":"a","pages":[)" + leaf("b") + "]}]}", "v1p.json", "/pages/0/pages needs format version 2");
        check(layoutError(v1 + R"("pages":[)" + leaf("a") + "]}", "v1.json", ps).empty(), "a version 1 file of elements passes");
    }
    // A shared selection and a widget's 128 parameters (RFC 0051, #716): a selection of the operators that a widget, a
    // detail and a rule share passes; each rule broken is refused by name; a widget binds 128 parameters, not 129.
    {
        const std::string head = R"({"format":"oscairn.layout","version":2,"screen":{"mode":"full","min":{"width":1,"height":1}},"pages":[{"id":"s","elements":[)";
        const std::string tail = "]}]}";
        const std::string sel = R"({"element":"selection","id":"op","count":2,"label":"Operator"})";
        const auto widget = [](const std::string& fields) {
            return R"({"element":"widget","source":"widgets/w.slint","component":"W","api":1,"place":{"x":0,"y":0,"w":1,"h":1},"fallback":{"element":"knob","parameter":)" +
                   ref("Master", "", "0") + "}" + fields + "}";
        };
        const std::string detail = R"({"element":"detail","from":"op","elements":[{"element":"knob","parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}}]})";
        const std::string rule = R"({"element":"knob","parameter":)" + ref("Master", "", "0") + R"(,"visible":{"table":"op","rows":[2]}})";
        const std::string e = layoutError(head + sel + "," + widget(R"(,"selection":"op")") + "," + detail + "," + rule + tail, "sel.json", ps);
        check(e.empty(), "a selection a widget, a detail and a rule share passes" + (e.empty() ? "" : ": " + e));
        expect(head + widget(R"(,"selection":"ops")") + "," + sel + tail, "sw.json", "/selection points to no selection or table on the page: \"ops\"");
        expect(head + R"({"element":"selection","id":"op","count":65})" + tail, "sc.json", "\"count\" is not a whole number from 1 to 64");
        expect(head + R"({"element":"selection","id":"op"})" + tail, "sn.json", "needs a \"count\"");
        expect(head + sel + R"(,{"element":"detail","from":"op","elements":[{"element":"selection","id":"in","count":2}]})" + tail, "sd.json", "is a selection inside a detail");
        expect(head + sel + "," + sel + tail, "s2.json", "uses id \"op\" twice");
        expect(R"({"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":1,"height":1}},"pages":[{"id":"s","elements":[)" + sel + tail, "s1.json",
               "is a selection, which needs format version 2");
        const auto bound = [&](int n) {
            std::string list = R"(,"parameters":[)";
            for(int i = 0; i < n; ++i) list += (i ? "," : "") + ref("Master", "", "0");
            return head + widget(list + "]") + tail;
        };
        check(layoutError(bound(128), "p128.json", ps).empty(), "a widget binds 128 parameters");
        expect(bound(129), "p129.json", "/parameters binds more than 128 parameters");
        // A widget's screen-knob mapping (#736): one list of bound-parameter indices per entry of its selection.
        const std::string mapped = head + sel + "," + widget(R"(,"selection":"op","parameters":[{"id":1},{"id":2},{"id":3},{"id":4}],"knobs":[[2,1],[3,0]])") + tail;
        check(layoutError(mapped, "knobs.json", ps).empty(), "a widget mapping its selection's entries to knobs passes");
        expect(head + widget(R"(,"parameters":[{"id":1}],"knobs":[[0],[0]])") + tail, "knobs.json", "/knobs needs a \"selection\"");
        expect(head + sel + "," + widget(R"(,"selection":"op","parameters":[{"id":1}],"knobs":[[0]])") + tail, "knobs.json", "has 1 entries; selection \"op\" has 2");
        expect(head + sel + "," + widget(R"(,"selection":"op","parameters":[{"id":1}],"knobs":[[0],[2]])") + tail, "knobs.json", "is not a bound parameter index (0 to 0)");
        expect(head + sel + "," + widget(R"(,"selection":"op","parameters":[{"id":1}],"knobs":[[0],[1.5]])") + tail, "knobs.json", "is not a whole number");
        expect(head + sel + "," + widget(R"(,"selection":"op","parameters":[{"id":1}],"knobs":[[0],[1e999]])") + tail, "knobs.json", "is not a whole number");
        expect(head + sel + "," + widget(R"(,"selection":"op","parameters":[{"id":1}],"knobs":[[0],[9223372036854775808]])") + tail, "knobs.json", "is not a bound parameter index (0 to 0)");
    }
    // The host's item picker (RFC 0052): ids and types, optional names and versions, and a mode filter
    // whose parameter must be stepped. The same id is unique across all of a plugin's layout files.
    {
        auto modes = ps;
        Control::ParamInfo mode = param(300, "Mode", 0, 0);
        mode.stepped = true;
        modes.push_back(mode);
        const auto picker = [](const std::string& fields) { return R"({"element":"item-picker",)" + fields + "}"; };
        const auto one = picker(R"("id":"reverb","type":"org.oscairn.effects.reverb-model","label":"Model","none":"None","maxVersion":1)");
        const auto two = picker(R"("id":"reverb-2","type":"org.oscairn.effects.reverb-model","maxVersion":0,"filter":{"field":"mode","param":300})");
        check(layoutError(layout(one + "," + two), "pickers.json", modes).empty(), "single and multiple pickers, including a mode filter, pass");
        for(const auto& [element, why] : std::vector<std::pair<std::string, std::string>>{
                 {picker(R"("type":"org.example.model")"), "needs a \"id\""},
                 {picker(R"("id":"","type":"org.example.model")"), "1 to 32 bytes"},
                 {picker(R"("id":"Reverb","type":"org.example.model")"), "1 to 32 bytes"},
                 {picker(R"("id":"reverb")"), "needs a \"type\""},
                 {picker(R"("id":"reverb","type":"oscairn.performance")"), "item type's ID"},
                 {picker(R"("id":"reverb","type":"org..model")"), "item type's ID"},
                 {picker(R"("id":"reverb","type":"org.example.model","none":"")"), "1 to 32 bytes"},
                 {picker(R"("id":"reverb","type":"org.example.model","maxVersion":-1)"), "0 to 4294967295"},
                 {picker(R"("id":"reverb","type":"org.example.model","maxVersion":1.5)"), "whole number"},
                 {picker(R"("id":"reverb","type":"org.example.model","maxVersion":4294967296)"), "0 to 4294967295"},
                 {picker(R"("id":"reverb","type":"org.example.model","filter":{"field":"Mode","param":300})"), "1 to 32 bytes"},
                 {picker(R"("id":"reverb","type":"org.example.model","filter":{"field":"mode","param":1})"), "not stepped"},
                 {picker(R"("id":"reverb","type":"org.example.model","filter":{"field":"mode","param":999})"), "resolves to no parameter"},
                 {picker(R"("id":"reverb","type":"org.example.model","filter":{"field":"mode","param":0})"), "resolves to no parameter with id 0"},
                 {picker(R"("id":"reverb","type":"org.example.model","filter":{"field":"mode","param":4294967296})"), "is not a parameter id"},
                 {picker(R"("id":"reverb","type":"org.example.model","parameter":{"id":1})"), "field the format does not define"},
                 {picker(R"("id":"reverb","type":"org.example.model","fallback":{"element":"label"})"), "field the format does not define"}})
            check(!layoutError(layout(element), "bad-picker.json", modes).empty() && layoutError(layout(element), "bad-picker.json", modes).find(why) != std::string::npos,
                  "item-picker refused for " + why);
        check(!layoutError(layout(one + "," + one), "duplicate.json", modes).empty(), "a picker id used twice is refused");
        std::set<std::string> ids;
        check(layoutError(layout(one), "one.json", modes, ids).empty(), "the first layout file's picker is valid");
        check(!layoutError(layout(one), "two.json", modes, ids).empty(), "the same picker id in another layout file is refused");
        std::set<std::string> untouched;
        check(!layoutError(layout(picker(R"("id":"bad","type":"oscairn.performance")")), "bad.json", modes, untouched).empty(), "an invalid picker is refused");
        check(untouched.empty(), "a refused file does not commit picker ids");
    }

    // Not JSON at all.
    check(layoutError("not json", "x.json", ps).find("not valid JSON") != std::string::npos, "a file that is not JSON is refused");

    // Layout folders per plugin id (#699): a bundle of several plugins gives each its own
    // Layouts/<id>/, the plain Layouts/ is the fallback, and an id that is not one safe path
    // component never names a folder (oscairn-layout's tests/folders.rs, the same cases).
    {
        namespace fs = std::filesystem;
        const fs::path root = fs::temp_directory_path() / ("oscairn-layout-folders-" + std::to_string(std::chrono::steady_clock::now().time_since_epoch().count()));
        const fs::path build = root / "effects.clap";
        fs::create_directories(build / "Layouts" / "org.example.reverb");
        fs::create_directories(build / "Layouts" / "org.example.delay");
        fs::create_directories(build / "evil");
        check(layoutFolder(build, "org.example.reverb") == build / "Layouts" / "org.example.reverb", "a plugin of a bundle reads its own folder");
        check(layoutFolder(build, "org.example.delay") == build / "Layouts" / "org.example.delay", "the bundle's other plugin reads its own");
        check(layoutFolder(build, "org.example.rotary") == build / "Layouts", "a plugin without a folder of its own reads the plain one");
        check(layoutFolder(build, "../evil") == build / "Layouts", "a separator never names a folder");
        fs::create_directories(build / "Layouts" / "widgets");
        check(layoutFolder(build, "widgets") == build / "Layouts", "a plugin called widgets reads the plain layouts");
        // Compared as listed: a folder in another case is not the id's, as on a case-sensitive device.
        fs::create_directories(build / "Layouts" / "ORG.EXAMPLE.ROTARY");
        check(layoutFolder(build, "org.example.rotary") == build / "Layouts", "a folder in another case is not the id's");
        // A link is never the id's folder (skipped where links cannot be made).
        std::error_code linkError;
        fs::create_directory_symlink(build / "evil", build / "Layouts" / "org.example.linked", linkError);
        if(!linkError) check(layoutFolder(build, "org.example.linked") == build / "Layouts", "a linked folder is not the id's");
        std::ofstream(root / "single.so").put('\0');
        check(layoutFolder(root / "single.so", "org.example.single") == root / "Layouts", "a build file: the folder beside it");
        // Directory bundle (macOS .clap) falls back to parent/Layouts when build/Layouts does not exist, and prefers build/Layouts when both exist.
        const fs::path macDir = root / "macos";
        const fs::path macBundle = macDir / "fm.clap";
        fs::create_directories(macBundle / "Contents" / "MacOS");
        fs::create_directories(macDir / "Layouts");
        check(layoutFolder(macBundle, "org.example.fm") == macDir / "Layouts", "a directory bundle without internal Layouts/ falls back to parent/Layouts");
        fs::create_directories(macBundle / "Layouts");
        check(layoutFolder(macBundle, "org.example.fm") == macBundle / "Layouts", "a directory bundle prefers its own Layouts/ over parent/Layouts");
        fs::remove_all(root);
        for(const std::string good : std::vector<std::string>{"org.oscairn.reverb", "a", "x-y_z.9", std::string(128, 'a')})
            check(layoutFolderName(good), "names a folder: " + good);
        for(const std::string bad : std::vector<std::string>{"widgets", "Widgets", "a.", "con", "NUL.json", "com1", "", ".", "..", "...", "a/b", "..\\b", "/abs", "a:b", "a b", "\xc3\xa9", std::string("a\0b", 3), std::string(129, 'a')})
            check(!layoutFolderName(bad), "names no folder: " + bad);
        // A widget's source stays in its own layout folder's widgets/ (RFC 0051, #699).
        const fs::path own = fs::path("/b") / "Layouts" / "org.example.reverb";
        check(layoutWidgetFile(own, "widgets/vowel.slint") == own / "widgets/vowel.slint", "a widget in the layout's own widgets/");
        check(layoutWidgetFile(own, "widgets/images/a.png") == own / "widgets/images/a.png", "a widget's image under it");
        for(const std::string bad : std::vector<std::string>{"vowel.slint", "widgets", "widgets/.. ", "widgets/...", "widgets/a.", "widgets/con", "widgets/aux.slint", "widgets/", "widgets//a", "widgets/../../org.example.delay/widgets/a.slint", "widgets/./a",
                                                             "/widgets/a", "../org.example.delay/widgets/a.slint", "org.example.delay/widgets/a.slint", "widgets\\..\\a", "widgets/c:a"})
            check(layoutWidgetFile(own, bad).empty(), "a widget source refused: " + bad);
    }

    if(failures) { std::fprintf(stderr, "FAILED\n"); return 1; }
    std::printf("PASSED\n");
    return 0;
}
