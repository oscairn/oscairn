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
#include <cstdio>
#include <string>
#include <vector>

using namespace oscairn;

namespace
{
    int failures = 0;
    void check(bool ok, const std::string& what) { if(!ok) { std::fprintf(stderr, "FAIL: %s\n", what.c_str()); ++failures; } }

    // oscairn.ui's fields (core/clap-ext/include/oscairn-clap/ui.h), as the layout's "field" names.
    constexpr uint32_t F_ATTACK = 2, F_OPERATOR_LEVEL = 98, F_RATIO = 99, F_ALGORITHM = 96;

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

    // Each kind of error is refused, naming the file, the JSON path and the problem.
    const auto expect = [&](const std::string& text, const char* file, const char* sub) {
        const std::string e = layoutError(text, file, ps);
        check(!e.empty() && e.find(sub) != std::string::npos,
              std::string("refused for \"") + sub + "\" (got: " + (e.empty() ? "no error" : e) + ")");
    };
    // Schema: wrong version, an element type the format does not know.
    expect(R"({"format":"oscairn.layout","version":2,"screen":{"mode":"full","min":{"width":1,"height":1}},"pages":[]})", "v2.json", "is not oscairn.layout version 1");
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
    // Not JSON at all.
    check(layoutError("not json", "x.json", ps).find("not valid JSON") != std::string::npos, "a file that is not JSON is refused");

    if(failures) { std::fprintf(stderr, "FAILED\n"); return 1; }
    std::printf("PASSED\n");
    return 0;
}
