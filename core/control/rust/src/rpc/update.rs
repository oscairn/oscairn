// SPDX-License-Identifier: AGPL-3.0-or-later
//! `system.update` (RFC 0028, #219): the system updates Settings asks for. The engine cannot do them, as its chroot sees
//! neither the other systems nor the boot folder: it passes a word through a pipe to a program outside
//! (devices/roland-fantom0/bundle/oscairn-fantom-update, `serve`), which leaves its answer in a file beside the pipe. The
//! engine takes that file away as it asks, so while there is none the work goes on. Nothing here waits.

use super::{fields, invalid, string, Result};
use crate::json::Value;
use std::path::Path;

/// What can be asked for: that program's own commands.
const WORDS: [&str; 6] = ["status", "check", "look", "download", "usb", "previous"];

pub(super) fn update(p: &Value) -> Result<String> {
    fields(p, &["do"])?;
    let word = match p.member("do") {
        None => None,
        v => Some(string(v)?),
    };
    if word.is_some_and(|w| !WORDS.contains(&w)) {
        return Err(invalid("do is status, check, look, download, usb or previous"));
    }
    match std::env::var_os("OSCAIRN_UPDATE_PIPE").filter(|f| !f.is_empty()) {
        Some(pipe) => ask(Path::new(&pipe), word),
        None => Ok(r#"{"supported":false}"#.to_owned()),
    }
}

#[cfg(not(unix))]
fn ask(_pipe: &Path, _word: Option<&str>) -> Result<String> {
    Ok(r#"{"supported":false}"#.to_owned())
}

#[cfg(unix)]
fn ask(pipe: &Path, word: Option<&str>) -> Result<String> {
    use super::Failure;
    use crate::json;
    use std::io::{Read, Write};
    use std::os::unix::fs::OpenOptionsExt;
    let failed = |why: String| Failure::new(-32005, why);
    // Opened without waiting: refused when nothing reads it.
    let mut to = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(pipe)
        .map_err(|_| failed("updates cannot be asked for: the program that installs them is not running".into()))?;
    let file = pipe.with_extension("json");
    let busy = || Ok(r#"{"supported":true,"busy":true}"#.to_owned());
    let done = file.exists();
    match word {
        Some(word) if done => {
            super::remove(&file).map_err(|why| failed(format!("cannot remove {}: {why}", file.display())))?;
            to.write_all(format!("{word}\n").as_bytes()).map_err(|e| failed(format!("updates cannot be asked for: {e}")))?;
            return busy();
        }
        Some(word) if word != "status" => return Err(Failure::with_data(-32007, "An update is being looked for or installed already", r#"{"reason":"busy"}"#)),
        _ if !done => return busy(),
        _ => {}
    }
    let mut text = String::new();
    let read = std::fs::File::open(&file).and_then(|f| f.take(super::MAX_MESSAGE_BYTES as u64).read_to_string(&mut text));
    // One line, as a reply is: a cut or an empty one does not parse.
    let line = text.lines().next().unwrap_or_default().as_bytes();
    let object = json::preflight(line, 8).is_none() && matches!(json::parse(line), Some(Value::Object(_)));
    if read.is_err() || !object {
        return Err(failed("the program that installs updates gave no answer".into()));
    }
    Ok(format!(r#"{{"supported":true,"busy":false,"state":{}}}"#, String::from_utf8_lossy(line)))
}

#[cfg(all(test, unix))]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;

    #[test]
    #[allow(unsafe_code)] // libc's mkfifo
    fn a_word_goes_through_the_pipe_and_the_answer_comes_back() {
        let dir = std::env::temp_dir().join(format!("oscairn-update-rpc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (pipe, file) = (dir.join("update"), dir.join("update.json"));
        // Not the mkfifo program: a process started here holds the other tests' sockets for a moment.
        let path = std::ffi::CString::new(pipe.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        std::fs::write(&file, "{}").unwrap();
        let gone = ask(&pipe, Some("check")).unwrap_err();
        assert!(gone.code == -32005 && gone.message.contains("not running"), "{gone:?}");
        assert!(file.exists(), "nothing reads: nothing asked for");

        let mut reader = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(&pipe).unwrap();
        // Written while a word is on its way: the pipe is read once, and holds what was asked and no more.
        let mut heard = || {
            let mut b = [0; 64];
            let n = reader.read(&mut b).unwrap_or(0);
            String::from_utf8_lossy(&b[..n]).into_owned()
        };
        let busy = r#"{"supported":true,"busy":true}"#;
        std::fs::write(&file, "{\"did\":\"status\"}\n").unwrap();
        assert_eq!(ask(&pipe, None).unwrap(), r#"{"supported":true,"busy":false,"state":{"did":"status"}}"#);
        assert_eq!(heard(), "", "reading asks for nothing");
        assert_eq!(ask(&pipe, Some("check")).unwrap(), busy);
        assert!(!file.exists(), "the last answer is not taken for this one's");
        assert_eq!(heard(), "check\n");
        assert_eq!(ask(&pipe, None).unwrap(), busy);
        assert_eq!(ask(&pipe, Some("status")).unwrap(), busy, "a page opened meanwhile");
        assert_eq!(ask(&pipe, Some("download")).unwrap_err().code, -32007);
        assert_eq!(heard(), "", "one at a time");
        for bad in ["", "[1]", "{\"did\":", "\u{1}{}"] {
            std::fs::write(&file, bad).unwrap();
            assert!(ask(&pipe, None).unwrap_err().message.contains("gave no answer"), "{bad:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_its_own_words_are_passed_on() {
        let call = |params: &str| update(&crate::json::parse(params.as_bytes()).unwrap());
        for bad in [r#"{"do":"install /x"}"#, r#"{"do":"status\nusb"}"#, r#"{"do":1}"#, r#"{"file":"x"}"#] {
            assert_eq!(call(bad).unwrap_err().code, -32602, "{bad}");
        }
        assert_eq!(call("{}").unwrap(), r#"{"supported":false}"#, "no pipe named: a computer");
    }
}
