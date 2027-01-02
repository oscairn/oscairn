// SPDX-License-Identifier: AGPL-3.0-or-later
//! How long the texts a widget builds can get (RFC 0051, Security), bounded on what it compiled to, before it runs. A
//! text joined to itself doubles without a loop or an element (`b: a + a; c: b + b; ...`), and may do so only at a value
//! its trial never gives it, so the trial cannot find it.
//!
//! Every name that can hold a text (a property, a function's argument, a local variable, a repeater's row) is given the
//! longest text anything in the file puts in it, starting at none and raised until nothing changes. A name fed by its own
//! longer self never settles, and is refused.

use super::{MOST_TEXT, MOST_VALUE_TEXT};
use i_slint_compiler::expression_tree::{BuiltinFunction, Callable, Expression, TwoWayBinding};
use i_slint_compiler::langtype::{ElementType, Type};
use i_slint_compiler::namedreference::NamedReference;
use i_slint_compiler::object_tree::{visit_element_expressions, ElementRc};
use std::collections::HashMap;
use std::rc::Rc;

/// The longest a number is written (`f64::MIN` in full is 310 characters).
const NUMBER: f64 = 350.;
/// The most names a text may pass through, one feeding the next.
const ROUNDS: usize = 64;

/// What can hold a text. An element is told apart by its address: the elements outlive the check.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Name {
    /// A property, a function or a callback (what it returns), on the element that declares it: every instance of a
    /// component is one.
    Property(usize, String),
    /// An argument of a function or a callback.
    Argument(usize, String, usize),
    /// A local variable of a binding.
    Local(Option<(usize, String)>, String),
    /// A repeater's row.
    Row(usize),
}

/// An expression, the binding it is in (whose arguments and local variables it reads), and its element's place.
struct Source<'a> {
    at: &'a str,
    to: Vec<Name>,
    inside: Option<(usize, String)>,
    from: Expression,
}

fn address(e: &ElementRc) -> usize {
    Rc::as_ptr(e) as *const () as usize
}

/// The element that declares `name`, from `e` down through the components it is.
fn declared(e: &ElementRc, name: &str) -> (usize, String) {
    let mut e = e.clone();
    loop {
        let base = match &e.borrow().base_type {
            ElementType::Component(c) if !e.borrow().property_declarations.contains_key(name) => c.root_element.clone(),
            _ => break,
        };
        e = base;
    }
    (address(&e), name.into())
}

fn property((at, name): (usize, String)) -> Name {
    Name::Property(at, name)
}

fn named(r: &NamedReference) -> (usize, String) {
    declared(&r.element(), r.name())
}

/// Every name in `x` a text could be written to, or read from as a row.
fn names(x: &Expression, inside: &Option<(usize, String)>) -> Vec<Name> {
    let mut found = vec![];
    x.visit_recursive(&mut |x| match x {
        Expression::PropertyReference(r) => found.push(property(named(r))),
        Expression::ReadLocalVariable { name, .. } => found.push(Name::Local(inside.clone(), name.to_string())),
        Expression::RepeaterModelReference { element } => found.extend(element.upgrade().map(|e| Name::Row(address(&e)))),
        _ => {}
    });
    found
}

/// The longest text `x` can be, with what each name can hold so far. Not a text: none, or the longest it holds.
fn longest(x: &Expression, inside: &Option<(usize, String)>, most: &HashMap<Name, f64>) -> f64 {
    let of = |x: &Expression| longest(x, inside, most);
    let held = |n: Name| most.get(&n).copied().unwrap_or(0.);
    match x {
        Expression::StringLiteral(s) => s.len() as f64,
        Expression::PropertyReference(r) => held(property(named(r))),
        Expression::ReadLocalVariable { name, .. } => held(Name::Local(inside.clone(), name.to_string())),
        Expression::FunctionParameterReference { index, .. } => inside.as_ref().map_or(0., |(at, name)| held(Name::Argument(*at, name.clone(), *index))),
        Expression::RepeaterModelReference { element } => element.upgrade().map_or(0., |e| held(Name::Row(address(&e)))),
        Expression::Cast { from, to: Type::String } if from.ty() != Type::String => of(from).max(NUMBER),
        Expression::BinaryExpression { lhs, rhs, op: '+', .. } if lhs.ty() == Type::String || rhs.ty() == Type::String => of(lhs) + of(rhs),
        Expression::FunctionCall { function: Callable::Function(r) | Callable::Callback(r), .. } => held(property(named(r))),
        Expression::FunctionCall { function: Callable::Builtin(b), arguments, .. } => {
            let at = |k: usize| arguments.get(k).map_or(0., of);
            match b {
                // Digits not written in the file: unbounded.
                BuiltinFunction::ToFixed | BuiltinFunction::ToPrecision => NUMBER + arguments.get(1).map_or(0., written),
                // Every character of the text may be replaced, and an empty pattern matches between all of them.
                BuiltinFunction::StringReplaceAll => at(0) + (at(0) + 1.) * at(2),
                // A letter in the other case takes at most three times the bytes.
                BuiltinFunction::StringToLowercase | BuiltinFunction::StringToUppercase => 3. * at(0),
                // The text, its context, its domain and its plural, with an argument at each `{}`.
                BuiltinFunction::Translate => {
                    let text = at(0) + at(1) + at(2) + at(5);
                    text + text * at(3)
                }
                _ => arguments.iter().map(of).fold(0., f64::max),
            }
        }
        // These give nothing: what they write is a source of its own.
        Expression::SelfAssignment { .. } | Expression::StoreLocalVariable { .. } => 0.,
        // One of what it holds: a condition's side, a block's last or returned value, an array's or a struct's member.
        _ => {
            let mut most = 0f64;
            x.visit(|x| most = most.max(of(x)));
            most
        }
    }
}

/// A number written in the file, else unbounded.
fn written(x: &Expression) -> f64 {
    match x {
        Expression::Cast { from, .. } => written(from),
        Expression::NumberLiteral(n, _) => n.max(0.),
        _ => f64::INFINITY,
    }
}

/// Everything in `elements` that puts a text in a name, and every other expression of theirs.
fn sources(elements: &[(ElementRc, String)]) -> Vec<Source<'_>> {
    let mut all: Vec<Source> = vec![];
    for (e, at) in elements {
        visit_element_expressions(e, |x, name, _| {
            let inside = name.map(|n| declared(e, n));
            all.push(Source { at, to: inside.clone().map(property).into_iter().collect(), inside, from: x.clone() });
        });
        let el = e.borrow();
        // Two names bound both ways hold the same.
        let mut link = |name: &str, other: Name, x: Expression| {
            let own = property(declared(e, name));
            all.push(Source { at, to: vec![own], inside: None, from: x });
            all.push(Source { at, to: vec![other], inside: None, from: Expression::PropertyReference(NamedReference::new(e, name.into())) });
        };
        for (name, binding) in el.bindings_including_synthetic() {
            for other in &binding.borrow().two_way_bindings {
                match other {
                    TwoWayBinding::Property { property: r, .. } => link(name, property(named(r)), Expression::PropertyReference(r.clone())),
                    TwoWayBinding::ModelData { repeated_element, .. } => {
                        if let Some(row) = repeated_element.upgrade() {
                            link(name, Name::Row(address(&row)), Expression::RepeaterModelReference { element: repeated_element.clone() });
                        }
                    }
                }
            }
        }
        for (name, declaration) in &el.property_declarations {
            if let Some(r) = &declaration.is_alias {
                link(name, property(named(r)), Expression::PropertyReference(r.clone()));
            }
        }
        // A repeater's rows are its model's, and a row written is written there.
        if let Some(repeated) = el.repeated.as_ref().filter(|r| !r.is_conditional_element) {
            all.push(Source { at, to: vec![Name::Row(address(e))], inside: None, from: repeated.model.clone() });
            all.push(Source { at, to: names(&repeated.model, &None), inside: None, from: Expression::RepeaterModelReference { element: Rc::downgrade(e) } });
        }
    }
    // What is written inside those: assignments, local variables, arguments.
    let mut more = vec![];
    for s in &all {
        s.from.visit_recursive(&mut |x| {
            let mut put = |to: Vec<Name>, from: Expression| more.push(Source { at: s.at, to, inside: s.inside.clone(), from });
            match x {
                Expression::SelfAssignment { lhs, rhs, op, .. } => {
                    let from = match op {
                        '=' => (**rhs).clone(),
                        op => Expression::BinaryExpression { lhs: lhs.clone(), rhs: rhs.clone(), op: *op, source_location: None },
                    };
                    put(names(lhs, &s.inside), from);
                }
                Expression::StoreLocalVariable { name, value } => put(vec![Name::Local(s.inside.clone(), name.to_string())], (**value).clone()),
                Expression::FunctionCall { function: Callable::Function(r) | Callable::Callback(r), arguments, .. } => {
                    let (at, name) = named(r);
                    for (k, argument) in arguments.iter().enumerate() {
                        put(vec![Name::Argument(at, name.clone(), k)], argument.clone());
                    }
                }
                _ => {}
            }
        });
    }
    all.extend(more);
    all
}

/// Refuses a widget (`root` and all its `elements`) that can build a text of more than `MOST_TEXT` bytes, given value
/// texts and parameter names of at most `MOST_VALUE_TEXT`. Each element comes with its place, which starts the refusal.
pub fn bounded(root: &ElementRc, elements: &[(ElementRc, String)]) -> Result<(), String> {
    let refused = |at: &str| Err(format!("{at}it can build a text of more than {MOST_TEXT} bytes"));
    let sources = sources(elements);
    let mut most = HashMap::from([(property(declared(root, "texts")), MOST_VALUE_TEXT as f64), (property(declared(root, "names")), MOST_VALUE_TEXT as f64)]);
    // Where a name last grew: none once all have settled.
    let mut grew = None;
    for _ in 0..ROUNDS {
        grew = None;
        for s in sources.iter().filter(|s| !s.to.is_empty()) {
            let n = longest(&s.from, &s.inside, &most);
            if n > MOST_TEXT as f64 {
                return refused(s.at);
            }
            for to in &s.to {
                let held = most.entry(to.clone()).or_insert(0.);
                if n > *held {
                    *held = n;
                    grew = Some(s.at);
                }
            }
        }
        if grew.is_none() {
            break;
        }
    }
    // A text built on the way to something else (its length, whether it is empty) is built all the same.
    let mut over = grew;
    for s in &sources {
        s.from.visit_recursive(&mut |x| {
            let builds = matches!(x, Expression::BinaryExpression { op: '+', .. } | Expression::FunctionCall { function: Callable::Builtin(_), .. });
            if builds && over.is_none() && longest(x, &s.inside, &most) > MOST_TEXT as f64 {
                over = Some(s.at);
            }
        });
    }
    over.map_or(Ok(()), refused)
}
