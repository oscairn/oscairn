// SPDX-License-Identifier: AGPL-3.0-or-later
//! Resource budget and app-memory JSON-RPC handlers (`budget.*`, `memory.*`), matching
//! `core/control/src/json_rpc.cpp`.

use super::{array, boolean, encode, fields, invalid, join, number, string, Failure, Result};
use crate::json::{quote, Value};
use crate::session::{AppMemory, Budget, Session};

/// A byte count: exact in an `f64` up to `2^53` (`json_rpc.cpp`'s `bytes()`).
fn bytes(v: Option<&Value>) -> Result<u64> {
    let n = number(v)?;
    if !(0.0..=9_007_199_254_740_992.0).contains(&n) || n.floor() != n {
        return Err(invalid("Integer outside permitted range"));
    }
    Ok(n as u64)
}

fn app_memory(v: Option<&Value>) -> Result<AppMemory> {
    let Some(v) = v else { return Err(invalid("Expected named parameters")) };
    fields(v, &["app", "reserve", "dropNext"])?;
    Ok(AppMemory { app: string(v.member("app"))?.to_owned(), reserve: bytes(v.member("reserve"))?, ..AppMemory::default() })
}

fn app_list(apps: &[AppMemory], state: bool) -> String {
    let out: Vec<String> = apps
        .iter()
        .map(|a| {
            if state {
                format!(r#"{{"app":{},"reserve":{},"reason":{},"locked":{}}}"#, quote(&a.app), a.reserve, quote(&a.reason), a.locked)
            } else {
                format!(r#"{{"app":{},"reserve":{}}}"#, quote(&a.app), a.reserve)
            }
        })
        .collect();
    join(&out)
}

/// Dispatches `budget.*` and `memory.*` RPC calls.
pub(super) fn call(session: &mut Session, client_app: &str, method: &str, p: &Value) -> Result<String> {
    match method {
        "budget.set" => {
            fields(p, &["cpu", "memory", "device", "system", "floor", "margin", "available", "appCap"])?;
            let mut b = Budget { cpu: number(p.member("cpu"))?, ..Budget::default() };
            if p.member("memory").is_some() {
                b.memory = bytes(p.member("memory"))?;
            }
            if p.member("device").is_some() {
                b.device = bytes(p.member("device"))?;
            }
            if p.member("system").is_some() {
                b.system = bytes(p.member("system"))?;
            }
            if p.member("floor").is_some() {
                b.floor = bytes(p.member("floor"))?;
            }
            if p.member("margin").is_some() {
                b.margin = bytes(p.member("margin"))?;
            }
            if p.member("available").is_some() {
                b.available = bytes(p.member("available"))?;
            }
            if p.member("appCap").is_some() {
                b.app_cap = bytes(p.member("appCap"))?;
            }
            session.set_budget(b).map_err(|e| Failure::new(-32602, e))?;
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "budget.forget" => {
            fields(p, &[])?;
            session.forget_measurements();
            Ok(r#"{"forgotten":true}"#.to_owned())
        }
        "budget.estimate" => {
            fields(p, &["directory"])?;
            let dir = if p.member("directory").is_some() { string(p.member("directory"))? } else { "" };
            let e = session.estimate(dir).map_err(|x| Failure::new(-32005, x))?;
            let plugins: Vec<String> = e
                .plugins
                .iter()
                .map(|x| {
                    format!(
                        r#"{{"name":{},"plugin":{},"cpu":{},"memory":{},"measured":{},"earlier":{}}}"#,
                        quote(&x.name),
                        quote(&x.plugin),
                        encode(x.cpu),
                        x.memory,
                        x.measured && !x.earlier,
                        x.earlier
                    )
                })
                .collect();
            Ok(format!(
                r#"{{"cpu":{},"memory":{},"fits":{},"seamless":{},"fades":{},"longest":{},"cores":{},"uncertain":{},"budget":{{"cpu":{},"memory":{}}},"plugins":{}}}"#,
                encode(e.cpu),
                e.memory,
                e.fits,
                e.seamless,
                e.fades,
                encode(e.longest),
                e.cores,
                e.uncertain,
                encode(e.budget.cpu),
                e.budget.memory,
                join(&plugins)
            ))
        }
        "memory.alwaysAvailable" => {
            fields(p, &["apps"])?;
            let mut apps = Vec::new();
            for a in array(p.member("apps"), 64, 1)? {
                apps.push(app_memory(Some(a))?);
            }
            session.set_always_available(apps).map_err(|e| Failure::new(-32005, e))?;
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "memory.launch" => {
            let app = app_memory(Some(p))?;
            let drop_next = p.member("dropNext").is_some() && boolean(p.member("dropNext"))?;
            let l = session.launch_app(app, drop_next).map_err(|e| Failure::new(-32602, e))?;
            Ok(format!(r#"{{"admitted":{},"offerNext":{},"reason":{}}}"#, l.admitted, l.offer_next, quote(&l.reason)))
        }
        "memory.reserve" | "memory.unreserve" => {
            let end = method == "memory.unreserve";
            if end {
                fields(p, &["app"])?;
            } else {
                fields(p, &["app", "reason"])?;
            }
            let mut app = client_app.to_owned();
            if p.member("app").is_some() {
                let named = string(p.member("app"))?;
                if !app.is_empty() && named != app {
                    return Err(Failure::new(-32008, "An app reserves only itself"));
                }
                app = named.to_owned();
            }
            if app.is_empty() {
                return Err(Failure::new(-32602, "memory.reserve names the app"));
            }
            let reason = if end { "" } else { string(p.member("reason"))? };
            session.reserve_app(&app, reason).map_err(|e| Failure::new(-32005, e))?;
            Ok(if end { r#"{"ended":true}"# } else { r#"{"reserved":true}"# }.to_owned())
        }
        "memory.lock" | "memory.unlock" => {
            fields(p, &["app"])?;
            let lock = method == "memory.lock";
            session.lock_app(string(p.member("app"))?, lock).map_err(|e| Failure::new(-32005, e))?;
            Ok(if lock { r#"{"locked":true}"# } else { r#"{"locked":false}"# }.to_owned())
        }
        "memory.letGo" => {
            fields(p, &["app", "force"])?;
            let force = p.member("force").is_some() && boolean(p.member("force"))?;
            session.let_go_app(string(p.member("app"))?, force).map_err(|e| Failure::new(-32005, e))?;
            Ok(r#"{"letGo":true}"#.to_owned())
        }
        "memory.shell" => {
            fields(p, &["bytes"])?;
            session.set_shell_memory(bytes(p.member("bytes"))?).map_err(|e| Failure::new(-32005, e))?;
            Ok(r#"{"accepted":true}"#.to_owned())
        }
        "memory.closed" => {
            fields(p, &["app"])?;
            session.app_closed(string(p.member("app"))?);
            Ok(r#"{"closed":true}"#.to_owned())
        }
        "memory.state" => {
            fields(p, &[])?;
            let m = session.memory_state();
            Ok(format!(
                r#"{{"device":{},"reserved":{},"share":{},"floor":{},"margin":{},"committed":{},"opportunistic":{},"available":{},"systemAvailable":{},"shell":{},"running":{},"alwaysAvailable":{},"recent":{},"nextPrepared":{},"nextCommitted":{}}}"#,
                m.device,
                m.reserved,
                m.share,
                m.floor,
                m.margin,
                m.committed,
                m.opportunistic,
                m.available,
                m.system_available,
                m.shell,
                app_list(&m.running, true),
                app_list(&m.always_available, false),
                join(&m.recent.iter().map(|a| format!(r#"{{"app":{},"letGo":{}}}"#, quote(&a.app), a.let_go)).collect::<Vec<_>>()),
                m.next_prepared,
                m.next_committed
            ))
        }
        "memory.release" => {
            fields(p, &[])?;
            let r = session.release_residents();
            Ok(format!(r#"{{"instances":{},"bytes":{}}}"#, r.instances, r.bytes))
        }
        _ => Err(Failure::new(-32601, "Method not found")),
    }
}

#[cfg(test)]
mod tests {
    use crate::{JsonRpc, Session};

    fn req(rpc: &mut JsonRpc, s: &mut Session, body: &str) -> String {
        rpc.dispatch(s, body.as_bytes()).unwrap_or_default()
    }

    #[test]
    fn rpc_budget_and_memory_round_trip() -> Result<(), String> {
        let mut s = Session::new(48000.0, 512)?;
        let meas = std::env::temp_dir().join(format!("oscairn-rpc-budget-test-{}.json", std::process::id()));
        s.set_measurements_path(meas.clone());
        let mut rpc = JsonRpc::new();

        // 8 GiB budget past 32 bits.
        let r = req(
            &mut rpc,
            &mut s,
            r#"{"jsonrpc":"2.0","id":1,"method":"budget.set","params":{"cpu":0.8,"device":8589934592,"system":1073741824,"floor":536870912,"margin":268435456,"appCap":1073741824}}"#,
        );
        assert_eq!(r, r#"{"jsonrpc":"2.0","id":1,"result":{"accepted":true}}"#);

        // Byte count past 2^53 (2^53 + 2 is the first integer strictly above 2^53 in IEEE 754 f64, matching C++ json_rpc.cpp).
        let bad = req(&mut rpc, &mut s, r#"{"jsonrpc":"2.0","id":2,"method":"budget.set","params":{"cpu":0,"device":9007199254740994}}"#);
        assert!(bad.contains(r#""code":-32602"#), "{bad}");
        assert!(bad.contains("Integer outside permitted range"), "{bad}");

        // Negative byte count rejected.
        let neg = req(&mut rpc, &mut s, r#"{"jsonrpc":"2.0","id":3,"method":"memory.shell","params":{"bytes":-1}}"#);
        assert!(neg.contains(r#""code":-32602"#), "{neg}");

        // Shell, alwaysAvailable, launch, reserve, lock, state, release, estimate, forget.
        assert!(req(&mut rpc, &mut s, r#"{"jsonrpc":"2.0","id":4,"method":"memory.shell","params":{"bytes":134217728}}"#).contains(r#""accepted":true"#));
        assert!(
            req(&mut rpc, &mut s, r#"{"jsonrpc":"2.0","id":5,"method":"memory.alwaysAvailable","params":{"apps":[{"app":"sys","reserve":67108864}]}}"#)
                .contains(r#""accepted":true"#)
        );
        let empty = req(&mut rpc, &mut s, r#"{"jsonrpc":"2.0","id":17,"method":"memory.alwaysAvailable","params":{"apps":[]}}"#);
        assert!(empty.contains(r#""code":-32602"#), "{empty}");
        let state = req(&mut rpc, &mut s, r#"{"jsonrpc":"2.0","id":18,"method":"memory.state","params":{}}"#);
        assert!(state.contains(r#""app":"sys""#), "an empty apps array cleared the reservations: {state}");
        let launched = req(&mut rpc, &mut s, r#"{"jsonrpc":"2.0","id":6,"method":"memory.launch","params":{"app":"looper","reserve":268435456}}"#);
        assert_eq!(launched, r#"{"jsonrpc":"2.0","id":6,"result":{"admitted":true,"offerNext":false,"reason":""}}"#);
        assert!(req(&mut rpc, &mut s, r#"{"jsonrpc":"2.0","id":7,"method":"memory.reserve","params":{"app":"looper","reason":"recording"}}"#)
            .contains(r#""reserved":true"#));
        assert!(req(&mut rpc, &mut s, r#"{"jsonrpc":"2.0","id":8,"method":"memory.lock","params":{"app":"looper"}}"#).contains(r#""locked":true"#));
        let st = req(&mut rpc, &mut s, r#"{"jsonrpc":"2.0","id":9,"method":"memory.state","params":{}}"#);
        assert!(st.contains(r#""shell":134217728"#), "{st}");
        assert!(st.contains(r#""reason":"recording","locked":true"#), "{st}");
        assert!(req(&mut rpc, &mut s, r#"{"jsonrpc":"2.0","id":10,"method":"memory.letGo","params":{"app":"looper"}}"#).contains(r#""code":-32005"#));
        assert!(req(&mut rpc, &mut s, r#"{"jsonrpc":"2.0","id":11,"method":"memory.unlock","params":{"app":"looper"}}"#).contains(r#""locked":false"#));
        assert!(req(&mut rpc, &mut s, r#"{"jsonrpc":"2.0","id":12,"method":"memory.unreserve","params":{"app":"looper"}}"#).contains(r#""ended":true"#));
        assert!(req(&mut rpc, &mut s, r#"{"jsonrpc":"2.0","id":13,"method":"memory.closed","params":{"app":"looper"}}"#).contains(r#""closed":true"#));
        assert_eq!(
            req(&mut rpc, &mut s, r#"{"jsonrpc":"2.0","id":14,"method":"memory.release","params":{}}"#),
            r#"{"jsonrpc":"2.0","id":14,"result":{"instances":0,"bytes":0}}"#
        );
        let est = req(&mut rpc, &mut s, r#"{"jsonrpc":"2.0","id":15,"method":"budget.estimate","params":{}}"#);
        assert!(est.contains(r#""fits":true"#) && est.contains(r#""plugins":[]"#), "{est}");
        assert_eq!(
            req(&mut rpc, &mut s, r#"{"jsonrpc":"2.0","id":16,"method":"budget.forget","params":{}}"#),
            r#"{"jsonrpc":"2.0","id":16,"result":{"forgotten":true}}"#
        );
        let _ = std::fs::remove_file(&meas);
        Ok(())
    }
}
