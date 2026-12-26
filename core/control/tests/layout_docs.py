#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""The layout format's docs and schema agree (docs/layout-file.md, docs/layout-file.schema.json).

The elements table in the document names every element the schema's enum has, so an element added to
one and not the other fails here. A layout using a stepper and a range validates; a stepper without a
parameter and a range without its high end do not. What the schema cannot know -- that a range's ends
are of one kind, or that a stepper's parameter is a whole number -- is the check's job
(core/layout/rust, tested by core/control/rust/tests/layout_check.rs)."""
import json
import os
import re
import sys
from pathlib import Path

root = Path(__file__).resolve().parents[3]
doc = (root / 'docs/layout-file.md').read_text()
schema = json.loads((root / 'docs/layout-file.schema.json').read_text())

# The Elements table: its first column names the elements, a cell holding one or more of them.
table = doc.split('### Elements', 1)[1].split('###', 1)[0]
named = set()
for line in table.splitlines():
    cell = re.match(r'\|\s*(.*?)\s*\|', line)
    if cell:
        names = re.findall(r'`([a-z-]+)`', cell.group(1))
        if names and names != ['element']:
            named.update(names)
schema_elements = set(schema['$defs']['element']['properties']['element']['enum'])
assert named == schema_elements, f'docs name {sorted(named)}, the schema {sorted(schema_elements)}'

# The Pages section names every field a page has, at each level.
pages_doc = doc.split('### Pages', 1)[1].split('###', 1)[0]
for level in ('page', 'page2', 'page3'):
    for field in schema['$defs'][level]['properties']:
        assert f'`{field}`' in pages_doc, f'docs/layout-file.md "Pages" does not name the {level} field {field}'

try:
    import jsonschema
except ImportError:
    if os.environ.get('CI') and sys.platform.startswith('linux'):
        raise  # Linux CI installs it, so the schema is always checked there
    print('JSON Schema validator not installed; the docs table still matches the schema')
    raise SystemExit(0)

jsonschema.Draft202012Validator.check_schema(schema)
validator = jsonschema.Draft202012Validator(schema)
base = {'format': 'oscairn.layout', 'version': 1, 'screen': {'mode': 'full', 'min': {'width': 960, 'height': 560}}}


def refused(layout):
    return [e.message for e in validator.iter_errors(layout)]


# Both new elements, bound to a part's transpose and its key range (a host layout, as the PART page will be).
stepper = {'element': 'stepper', 'label': 'Transpose', 'parameter': {'module': 'Part', 'field': '', 'index': 0}}
range_ = {'element': 'range', 'label': 'Keys',
          'parameter': {'module': 'Part', 'field': 'keyLow', 'index': 1},
          'high': {'module': 'Part', 'field': 'keyHigh', 'index': 1}}
good = {**base, 'pages': [{'id': 'p', 'title': 'Part', 'elements': [
    stepper, range_, {**range_, 'learn': True, 'place': {'x': 0, 'y': 0, 'w': 4, 'h': 1}}, {'element': 'keyboard', 'place': {'x': 0, 'y': 1, 'w': 4, 'h': 1}}]}]}
assert refused(good) == [], refused(good)

assert refused({**base, 'pages': [{'id': 'p', 'title': 'Part', 'elements': [{'element': 'stepper'}]}]}), \
    'a stepper without a parameter is refused'
assert refused({**base, 'pages': [{'id': 'p', 'title': 'Part',
                                   'elements': [{'element': 'range', 'parameter': range_['parameter']}]}]}), \
    'a range without its high end is refused'
assert refused({**base, 'pages': [{'id': 'p', 'title': 'Part',
                                   'elements': [{'element': 'range', 'high': range_['high']}]}]}), \
    'a range without its low end is refused'
assert refused({**base, 'pages': [{'id': 'p', 'title': 'Part', 'elements': [{**range_, 'learn': 1}]}]}), \
    'learn is true or false'
assert refused({**base, 'pages': [{'id': 'p', 'title': 'Part', 'elements': [{'element': 'keyboard'}]}]}), \
    'a keyboard without a place is refused'

# The item picker (RFC 0052): the schema checks its shape and grammar; the parameter checks stay in
# layout.cpp/oscairn_layout, as for the other elements.
picker = {'element': 'item-picker', 'id': 'reverb', 'type': 'org.example.model', 'none': 'Oscairn',
          'maxVersion': 1, 'filter': {'field': 'mode', 'param': 12}}
def picker_file(element):
    return {**base, 'pages': [{'id': 'p', 'title': 'P', 'elements': [element]}]}

assert refused(picker_file(picker)) == [], refused(picker_file(picker))
for bad in (
        {'element': 'item-picker', 'type': 'org.example.model'},
        {**picker, 'id': ''}, {**picker, 'id': 'Reverb'},
        {**picker, 'type': 'oscairn.performance'}, {**picker, 'type': 'org..model'},
        {**picker, 'none': ''}, {**picker, 'maxVersion': -1}, {**picker, 'maxVersion': 1.5},
        {**picker, 'maxVersion': 4294967296}, {**picker, 'filter': {'field': 'Mode', 'param': 12}},
        {**picker, 'parameter': {'id': 1}}, {**picker, 'fallback': {'element': 'label'}}):
    assert refused(picker_file(bad)), bad

# The patch jack and the LED (#906): a whole-number parameter, groups in ascending order and a table's rows are the check's.
place = {'x': 0, 'y': 0, 'w': 4, 'h': 1}
jack = {'element': 'patch-jack', 'label': 'Cutoff 1 In', 'parameter': {'id': 1}, 'place': place,
        'groups': [{'label': 'LFO', 'first': 1}, {'label': 'Envelopes', 'first': 3}]}
led = {'element': 'led', 'label': 'LFO', 'feed': 'lfo', 'place': place}
for good in (jack, {**jack, 'dead': 1}, led, {'element': 'patch-jack', 'parameter': {'id': 1}},
             {'element': 'detail', 'from': 't', 'elements': [jack]}):
    assert refused(picker_file(good)) == [], refused(picker_file(good))
for bad in ({'element': 'patch-jack'}, {**jack, 'groups': []}, {**jack, 'groups': [{'label': '', 'first': 1}]},
            {**jack, 'groups': [{'label': 'LFO'}]}, {**jack, 'groups': [{'label': 'LFO', 'first': 1.5}]},
            {**jack, 'dead': 1.5}, {**jack, 'dead': 1, 'element': 'list'},
            {**jack, 'icon': 'edit'}, {**jack, 'element': 'list'}, {**jack, 'feed': 'lfo'},
            {'element': 'led', 'feed': 'lfo'}, {'element': 'led', 'place': place}, {**led, 'feed': ''},
            {**led, 'parameter': {'id': 1}}, {'element': 'detail', 'from': 't', 'elements': [led]}):
    assert refused(picker_file(bad)), bad

# Nested pages and the tabs block (RFC 0051 step 3, format version 2): three levels with their own placements validate;
# a placement outside the five, a fourth level, a page with both elements and pages, a fourth level of tabs, and either
# in a version 1 file do not.
leaf = {'id': 'x', 'title': 'X', 'elements': [stepper]}
nested = {**base, 'version': 2, 'tabs': {'levels': [{'placement': 'left'}, {'placement': 'bottom'}, {}]},
          'pages': [leaf, {'id': 'b', 'title': 'B', 'pages': [leaf, {'id': 'c', 'title': 'C', 'pages': [leaf, leaf]}]}]}
assert refused(nested) == [], refused(nested)
assert refused({**nested, 'tabs': {'levels': [{'placement': 'middle'}]}}), 'a placement outside the five is refused'
assert refused({**nested, 'tabs': {'levels': [{}, {}, {}, {}]}}), 'a fourth level of tabs is refused'
assert refused({**base, 'version': 2, 'pages': [{'id': 'a', 'pages': [{'id': 'b', 'pages': [{'id': 'c', 'pages': [leaf]}]}]}]}), \
    'a fourth level of pages is refused'
assert refused({**base, 'version': 2, 'pages': [{**leaf, 'pages': [leaf]}]}), 'a page with both elements and pages is refused'
assert refused({**nested, 'version': 1, 'pages': [leaf]}), 'a version 1 file with a tabs block is refused'
assert refused({**base, 'pages': [{'id': 'a', 'pages': [leaf]}]}), 'a version 1 file with nested pages is refused'
assert refused({**base, 'version': 3, 'pages': [leaf]}), 'version 3 is refused'

# The widget and selection elements (RFC 0051, format version 2, #625, #716) and the item picker: the schema accepts and
# refuses exactly what the check does, on fixtures/layout-cases.jsonl, a layout and the check's words (empty: accepted) a
# line, which core/control/rust/tests/layout_check.rs holds the check to. What only the check can know (a reference
# resolving, {i} bound, a place fitting the grid, a whole-number parameter, an id given twice or naming what the page
# lacks, a table's rows) is not among them.
class KeyTwice(ValueError):
    pass


def once(pairs):
    keys = [k for k, _ in pairs]
    if len(set(keys)) != len(keys):
        raise KeyTwice()
    return dict(pairs)


compared = 0
for line in (root / 'core/control/tests/fixtures/layout-cases.jsonl').read_text(encoding='utf-8').splitlines():
    case = json.loads(line)
    text = case['layout']
    try:
        layout = json.loads(text, object_pairs_hook=once)
    except KeyTwice:
        layout = None  # refused as the check refuses it (#722): a schema validator reads one value of a key given twice
    except ValueError:
        continue
    check_refuses = case['refused'] != ''
    schema_refuses = layout is None or bool(refused(layout))
    assert schema_refuses == check_refuses, f'the schema {"refuses" if schema_refuses else "accepts"} what the check ' \
        f'{"refuses" if check_refuses else "accepts"} ({case["refused"]!r}): {text[:300]} {refused(layout)[:2]}'
    compared += 1
assert compared > 60, f'only {compared} widget cases compared'

# A widget's screen-knob mapping (#736): per entry of its shared selection, indices into its bound parameters.
def knob_widget(knobs, selection=True):
    widget = {'element': 'widget', 'source': 'widgets/w.slint', 'component': 'W', 'api': 1,
              'place': {'x': 0, 'y': 0, 'w': 1, 'h': 1}, 'fallback': stepper,
              'parameters': [stepper['parameter'], range_['parameter']], 'knobs': knobs}
    if selection:
        widget['selection'] = 'op'
    return {**base, 'version': 2, 'pages': [{'id': 'p', 'title': 'P', 'elements': [
        {'element': 'selection', 'id': 'op', 'count': 2}, widget]}]}


assert refused(knob_widget([[1, 0], [0, 1]])) == [], refused(knob_widget([[1, 0], [0, 1]]))
assert refused(knob_widget([[0], [0]], selection=False)), 'a widget mapping knobs without a selection is refused'
assert refused(knob_widget([[0], [-1]])), 'a negative knob parameter index is refused'
assert refused(knob_widget([[0], [128]])), 'a knob parameter index past 127 is refused'
assert refused(knob_widget([[0], [0]] * 33)), 'more than 64 knob entries is refused'

# A widget's fallback (#914): one control, range, label or view, or a list of 1 to 128 of them.
def fallback_widget(fallback):
    return {**base, 'version': 2, 'pages': [{'id': 'p', 'title': 'P', 'elements': [
        {'element': 'widget', 'source': 'widgets/w.slint', 'component': 'W', 'api': 1,
         'place': {'x': 0, 'y': 0, 'w': 1, 'h': 1}, 'fallback': fallback}]}]}


label = {'element': 'label', 'text': 'Upper'}
for ok in (stepper, [stepper], [stepper, range_, label, {'element': 'view', 'name': 'fm'}], [label] * 128):
    assert refused(fallback_widget(ok)) == [], refused(fallback_widget(ok))
for bad in ([], [label] * 129, [[label]], [label, 1], [label, {'element': 'stepper'}],
            [label, fallback_widget(label)['pages'][0]['elements'][0]],
            [label, {'element': 'table', 'id': 't', 'rows': 1, 'columns': []}],
            [label, {'element': 'detail', 'from': 't', 'elements': []}],
            [label, {'element': 'selection', 'id': 's', 'count': 2}], [label, picker]):
    assert refused(fallback_widget(bad)), bad

# A page's own screen knobs (#473): parameters with an optional label, on a version 2 page of elements.
own = {**leaf, 'knobs': [{'parameter': stepper['parameter'], 'label': 'Key'}, {'parameter': {'id': 3}}]}
v2 = {**base, 'version': 2}
assert refused({**v2, 'pages': [own]}) == [], refused({**v2, 'pages': [own]})
assert refused({**v2, 'pages': [{'id': 'a', 'pages': [own]}]}) == [], 'a nested page has its own knobs'
assert refused({**base, 'pages': [own]}), 'a version 1 page with knobs is refused'
assert refused({**v2, 'pages': [{'id': 'a', 'pages': [leaf], 'knobs': own['knobs']}]}), 'knobs on a page of pages are refused'
for bad in ([], own['knobs'] * 33, [{'label': 'Key'}], [{**own['knobs'][0], 'at': 1}]):
    assert refused({**v2, 'pages': [{**leaf, 'knobs': bad}]}), bad

# A page titled by its first parameter's module (#909): at every level, in either version, true or false.
titled = {**leaf, 'titleFromModule': True}
assert refused({**base, 'pages': [titled]}) == [], refused({**base, 'pages': [titled]})
deep = {**v2, 'pages': [{'id': 'a', 'titleFromModule': True, 'pages': [{'id': 'b', 'titleFromModule': False, 'pages': [titled]}]}]}
assert refused(deep) == [], refused(deep)
for bad in (1, 'true', None):
    for pages in ([{**leaf, 'titleFromModule': bad}], [{'id': 'a', 'pages': [{**leaf, 'titleFromModule': bad}]}],
                  [{'id': 'a', 'pages': [{'id': 'b', 'pages': [{**leaf, 'titleFromModule': bad}]}]}]):
        assert refused({**v2, 'pages': pages}), f'titleFromModule {bad!r} is refused'

print('PASSED')
