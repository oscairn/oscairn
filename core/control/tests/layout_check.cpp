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
    const std::string valid = R"({"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":960,"height":560}},)"
        R"("logo":"ui/fm.png","palette":{"accent":"#d2e026"},)"
        R"("pages":[{"id":"patch","title":"Patch","elements":[)"
        R"({"element":"view","label":"Algorithm","name":"fm"},)"
        R"({"element":"knob","label":"Output","parameter":{"module":"Master","field":"","index":0},)"
        R"("visible":{"parameter":{"module":"Master","field":"","index":0},"value":1}},)"
        R"({"element":"label","label":"Output is sent to the main port","text":"Output is sent to the main port"},)"
        R"({"element":"image","label":"logo","source":"ui/fm.png"})"
        R"(]},{"id":"operators","title":"Operators","elements":[)"
        R"({"element":"table","id":"ops","label":"Operators","rows":8,)"
        R"("columns":[{"label":"Level","parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}},)"
        R"({"label":"Ratio","parameter":{"module":"OP{i}","field":"ratio","index":"{i}"}}]},)"
        R"({"element":"detail","id":"op-detail","label":"Selected operator","from":"ops","elements":[)"
        R"({"element":"slider","label":"Level","parameter":{"module":"OP{i}","field":"operatorLevel","index":"{i}"}},)"
        R"({"element":"switch","label":"Attack","parameter":{"module":"OP{i}","field":"attack","index":"{i}"}}]})"
        R"(],"visible":{"parameter":{"module":"Master","field":"","index":0},"value":1}}]})";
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
    // A table with no columns.
    expect(R"({"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":1,"height":1}},)"
        R"("pages":[{"id":"ops","title":"Ops","elements":[{"element":"table","id":"t","rows":8}]}]})", "c.json", "needs a \"columns\"");
    // Not JSON at all.
    check(layoutError("not json", "x.json", ps).find("not valid JSON") != std::string::npos, "a file that is not JSON is refused");

    if(failures) { std::fprintf(stderr, "FAILED\n"); return 1; }
    std::printf("PASSED\n");
    return 0;
}
