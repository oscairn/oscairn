// SPDX-License-Identifier: MIT
//! `#[derive(Params)]`: a plugin's parameter table declared as an enum, one variant per parameter, its discriminant
//! the parameter's id.
//!
//! ```text
//! #[derive(oscairn_plugin_derive::Params)]
//! #[repr(u32)]
//! enum P {
//!     #[param(name = "Gain", min = -60.0, max = 12.0, default = -6.0, module = "Output", unit = "dB")]
//!     Gain = 1,
//!     #[param(min = 0.0, max = 2.0, default = 0.0, labels = &["Sine", "Saw", "Square"])]
//!     Wave = 2,
//! }
//! // P::PARAMS is the table: const PARAMS: &'static [Param] = P::PARAMS; read with block.param(P::Gain as u32).
//! ```
//!
//! `min`, `max` and `default` are required; `name` defaults to the variant's name. Every other key is
//! `oscairn_plugin::Param`'s builder method of that name: `key = value` calls `.key(value)`, `key = (a, b)` calls
//! `.key(a, b)` and a bare `key` calls `.key()`, so an unknown key is the compiler's error at the key. The enum
//! must be `#[repr(u32)]` with an explicit discriminant on every variant (an id is the plugin's forever; the
//! compiler refuses two equal ones). The table is then checked at compile time by `oscairn_plugin::check_params`.
//! Plain `proc_macro` tokens, no syn or quote: the SDK builds offline with nothing but what it vendors.
use proc_macro::{Delimiter, Group, Literal, Punct, Spacing, Span, TokenStream, TokenTree};

#[proc_macro_derive(Params, attributes(param))]
pub fn derive_params(input: TokenStream) -> TokenStream {
    match expand(input) {
        Ok(out) => out,
        Err((span, message)) => error(span, message),
    }
}

type Failure = (Span, &'static str);

fn expand(input: TokenStream) -> Result<TokenStream, Failure> {
    let tokens: Vec<TokenTree> = input.into_iter().collect();
    let mut repr_u32 = false;
    let mut i = 0;
    let name = loop {
        match tokens.get(i) {
            Some(TokenTree::Punct(p)) if p.as_char() == '#' => {
                if let Some(TokenTree::Group(g)) = tokens.get(i + 1) {
                    repr_u32 |= is_repr_u32(g);
                }
                i += 2;
            }
            Some(TokenTree::Ident(word)) if word.to_string() == "struct" || word.to_string() == "union" => {
                return Err((word.span(), "derive(Params) is for an enum, one variant per parameter"));
            }
            Some(TokenTree::Ident(word)) if word.to_string() == "enum" => match tokens.get(i + 1) {
                Some(TokenTree::Ident(name)) => break name.clone(),
                _ => return Err((word.span(), "expected the enum's name")),
            },
            Some(_) => i += 1,
            None => return Err((Span::call_site(), "derive(Params) is for an enum")),
        }
    };
    let body = match tokens.get(i + 2) {
        Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Brace => g,
        Some(other) => return Err((other.span(), "derive(Params) takes no generics: the table is one const")),
        None => return Err((name.span(), "expected the enum's variants")),
    };
    if !repr_u32 {
        return Err((name.span(), "derive(Params) needs #[repr(u32)]: the discriminants are the parameters' u32 ids"));
    }
    let mut table = TokenStream::new();
    for variant in split_commas(body.stream()) {
        table.extend(param(&variant)?);
        table.extend([punct(',')]);
    }
    // impl Name { pub const PARAMS: &'static [::oscairn_plugin::Param] = &[table]; }
    // const _: () = ::oscairn_plugin::check_params(Name::PARAMS);
    let mut out: TokenStream = "impl".parse().unwrap();
    out.extend([TokenTree::Ident(name.clone())]);
    let mut items: TokenStream = "pub const PARAMS: &'static [::oscairn_plugin::Param] = &".parse().unwrap();
    items.extend([TokenTree::Group(Group::new(Delimiter::Bracket, table)), punct(';')]);
    out.extend([TokenTree::Group(Group::new(Delimiter::Brace, items))]);
    out.extend("const _: () = ::oscairn_plugin::check_params".parse::<TokenStream>().unwrap());
    let mut path = TokenStream::from(TokenTree::Ident(name));
    path.extend("::PARAMS".parse::<TokenStream>().unwrap());
    out.extend([TokenTree::Group(Group::new(Delimiter::Parenthesis, path)), punct(';')]);
    Ok(out)
}

/// One variant's `Param` expression: `::oscairn_plugin::Param::new(Self::V as u32, name, min, max, default)` and a
/// builder call for every other key.
fn param(variant: &[TokenTree]) -> Result<TokenStream, Failure> {
    let mut attribute = None;
    let mut i = 0;
    while let Some(TokenTree::Punct(p)) = variant.get(i) {
        if p.as_char() != '#' {
            break;
        }
        if let Some(TokenTree::Group(g)) = variant.get(i + 1) {
            let inner: Vec<TokenTree> = g.stream().into_iter().collect();
            if let [TokenTree::Ident(word), rest @ ..] = &inner[..] {
                if word.to_string() == "param" {
                    if attribute.is_some() {
                        return Err((word.span(), "one #[param(...)] per variant"));
                    }
                    match rest {
                        [TokenTree::Group(args)] if args.delimiter() == Delimiter::Parenthesis => attribute = Some(args.clone()),
                        _ => return Err((word.span(), "expected #[param(min = ..., max = ..., default = ...)]")),
                    }
                }
            }
        }
        i += 2;
    }
    let ident = match variant.get(i) {
        Some(TokenTree::Ident(ident)) => ident.clone(),
        Some(other) => return Err((other.span(), "expected a variant")),
        None => return Err((Span::call_site(), "expected a variant")),
    };
    match variant.get(i + 1) {
        Some(TokenTree::Punct(p)) if p.as_char() == '=' && variant.len() > i + 2 => {}
        Some(TokenTree::Group(g)) => return Err((g.span(), "a parameter's variant holds no fields")),
        _ => return Err((ident.span(), "give the variant its id: `Name = 1`; an id is the plugin's forever")),
    }
    let Some(attribute) = attribute else { return Err((ident.span(), "expected #[param(min = ..., max = ..., default = ...)]")) };

    let (mut name, mut min, mut max, mut default) = (None, None, None, None);
    let mut calls = TokenStream::new();
    for setting in split_commas(attribute.stream()) {
        let (key, value) = match &setting[..] {
            [TokenTree::Ident(key)] => (key.clone(), None),
            [TokenTree::Ident(key), TokenTree::Punct(eq), value @ ..] if eq.as_char() == '=' && !value.is_empty() => {
                (key.clone(), Some(value.iter().cloned().collect::<TokenStream>()))
            }
            [first, ..] => return Err((first.span(), "expected `key = value` or a bare `key`")),
            [] => continue,
        };
        let slot = match key.to_string().as_str() {
            "name" => &mut name,
            "min" => &mut min,
            "max" => &mut max,
            "default" => &mut default,
            _ => {
                // .key(value), .key(a, b) for key = (a, b), .key() for a bare key
                let args = match value {
                    None => TokenStream::new(),
                    Some(v) => match &v.clone().into_iter().collect::<Vec<_>>()[..] {
                        [TokenTree::Group(g)] if g.delimiter() == Delimiter::Parenthesis => g.stream(),
                        _ => v,
                    },
                };
                calls.extend([punct('.'), TokenTree::Ident(key), TokenTree::Group(Group::new(Delimiter::Parenthesis, args))]);
                continue;
            }
        };
        if slot.is_some() {
            return Err((key.span(), "this key is given twice"));
        }
        *slot = Some(value.ok_or((key.span(), "expected `key = value`"))?);
    }
    let (Some(min), Some(max), Some(default)) = (min, max, default) else {
        return Err((attribute.span(), "a parameter needs min, max and default"));
    };
    let name = name.unwrap_or_else(|| TokenTree::Literal(Literal::string(&ident.to_string())).into());

    let mut args: TokenStream = "Self::".parse().unwrap();
    args.extend([TokenTree::Ident(ident)]);
    args.extend("as u32,".parse::<TokenStream>().unwrap());
    for value in [name, min, max, default] {
        args.extend([TokenTree::Group(Group::new(Delimiter::None, value)), punct(',')]);
    }
    let mut out: TokenStream = "::oscairn_plugin::Param::new".parse().unwrap();
    out.extend([TokenTree::Group(Group::new(Delimiter::Parenthesis, args))]);
    out.extend(calls);
    Ok(out)
}

fn is_repr_u32(attribute: &Group) -> bool {
    let inner: Vec<TokenTree> = attribute.stream().into_iter().collect();
    match &inner[..] {
        [TokenTree::Ident(word), TokenTree::Group(args)] if word.to_string() == "repr" => {
            args.stream().into_iter().any(|t| matches!(t, TokenTree::Ident(w) if w.to_string() == "u32"))
        }
        _ => false,
    }
}

/// Tokens split at the commas between them (a group's commas are inside the group, not here).
fn split_commas(stream: TokenStream) -> Vec<Vec<TokenTree>> {
    let mut parts = vec![Vec::new()];
    for token in stream {
        match token {
            TokenTree::Punct(p) if p.as_char() == ',' => parts.push(Vec::new()),
            token => parts.last_mut().unwrap().push(token),
        }
    }
    parts.retain(|part| !part.is_empty());
    parts
}

fn punct(c: char) -> TokenTree {
    TokenTree::Punct(Punct::new(c, Spacing::Alone))
}

/// `::core::compile_error!("message");` at `span`.
fn error(span: Span, message: &str) -> TokenStream {
    let mut tokens: Vec<TokenTree> = "::core::compile_error!".parse::<TokenStream>().unwrap().into_iter().collect();
    tokens.push(TokenTree::Group(Group::new(Delimiter::Parenthesis, TokenTree::Literal(Literal::string(message)).into())));
    tokens.push(punct(';'));
    tokens
        .into_iter()
        .map(|mut t| {
            t.set_span(span);
            t
        })
        .collect()
}
