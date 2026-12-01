//! KDE Connect でつないでいるスマホなど。一覧は `kdeconnect-cli`、ファイルを開くのは
//! KDE Connect の sftp（D-Bus の `mountAndWait`・`getDirectories` を `busctl` で呼ぶ）。

use std::path::PathBuf;
use std::process::Command;

/// つないでいる機器（ペアリング済みで、今つながっている物）。
#[derive(Clone, Debug, PartialEq)]
pub struct Phone {
    pub id: String,
    pub name: String,
}

/// つないでいる機器の一覧。KDE Connect が入っていなければ空。
pub fn list() -> Vec<Phone> {
    crate::shell::output_within(Command::new("kdeconnect-cli").args(["-a", "--id-name-only"]), std::time::Duration::from_secs(2))
        .filter(|o| o.status.success())
        .map(|o| parse_list(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or_default()
}

/// `kdeconnect-cli -a --id-name-only` の「ID 名前」の行を読む。ID は D-Bus のパスに入れるので、英数字と _ だけを受け付ける。
fn parse_list(text: &str) -> Vec<Phone> {
    text.lines()
        .filter_map(|l| {
            let (id, name) = l.trim().split_once(' ')?;
            valid_id(id).then(|| Phone { id: id.to_string(), name: name.trim().chars().filter(|c| !c.is_control()).collect() })
        })
        .collect()
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// 機器のファイルをマウントし、開く場所（内部ストレージ。分からなければマウントした場所）を返す。
/// 時間がかかることがあるので、裏のスレッドから呼ぶ。
pub fn mount(id: &str) -> Result<PathBuf, String> {
    if !valid_id(id) {
        return Err("機器の ID が正しくありません".into());
    }
    let ok = sftp_call(id, "mountAndWait")?;
    let ok = serde_json::from_str::<serde_json::Value>(&ok).ok().and_then(|v| v.get("data")?.get(0)?.as_bool());
    if ok != Some(true) {
        let err = sftp_call(id, "getMountError").unwrap_or_default();
        let msg = json_string(&err).unwrap_or_default();
        return Err(if msg.is_empty() { "スマホ側でファイルへのアクセスを許可してください".into() } else { msg });
    }
    if let Some(p) = sftp_call(id, "getDirectories").ok().and_then(|j| first_directory(&j)) {
        return Ok(p);
    }
    sftp_call(id, "mountPoint").ok().and_then(|j| json_string(&j)).filter(|s| s.starts_with('/')).map(PathBuf::from).ok_or_else(|| "マウントした場所が分かりません".into())
}

/// 機器のファイルのマウントを外す。
pub fn unmount(id: &str) -> Result<(), String> {
    if !valid_id(id) {
        return Err("機器の ID が正しくありません".into());
    }
    sftp_call(id, "unmount").map(|_| ())
}

/// sftp のメソッドを呼び、busctl の JSON の出力を返す。
fn sftp_call(id: &str, method: &str) -> Result<String, String> {
    let path = format!("/modules/kdeconnect/devices/{id}/sftp");
    let out = Command::new("busctl")
        .args(["--user", "--timeout=30", "-j", "call", "org.kde.kdeconnect", &path, "org.kde.kdeconnect.device.sftp", method])
        .output()
        .map_err(|e| format!("busctl を動かせません: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(err.lines().find(|l| !l.trim().is_empty()).unwrap_or("失敗").trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `{"type":"s","data":["…"]}` の文字列。
fn json_string(json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    v.get("data")?.get(0)?.as_str().map(str::to_string)
}

/// `getDirectories` の `{"type":"a{sv}","data":[{"場所":{"type":"s","data":"名前"}}]}` から開く場所。
/// 内部ストレージ（Android の /storage/emulated/…）を先に、なければ名前の順で最初の物。
fn first_directory(json: &str) -> Option<PathBuf> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let map = v.get("data")?.get(0)?.as_object()?;
    let mut keys: Vec<&String> = map.keys().filter(|k| k.starts_with('/')).collect();
    keys.sort_by_key(|k| (!k.contains("/emulated/"), k.as_str()));
    keys.first().map(|k| PathBuf::from(k.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsing() {
        let v = parse_list("a1b2c3d4 My Phone\nbad/id Evil\n\n9b2a note\n");
        assert_eq!(v, vec![Phone { id: "a1b2c3d4".into(), name: "My Phone".into() }, Phone { id: "9b2a".into(), name: "note".into() }]);
        assert_eq!(json_string(r#"{"type":"s","data":["/run/user/1000/x"]}"#), Some("/run/user/1000/x".into()));
        let dirs = r#"{"type":"a{sv}","data":[{"/run/user/1000/x/storage/emulated/0":{"type":"s","data":"内部共有ストレージ"},"/run/user/1000/x/storage/AAAA":{"type":"s","data":"SD"}}]}"#;
        assert_eq!(first_directory(dirs), Some(PathBuf::from("/run/user/1000/x/storage/emulated/0")));
        assert_eq!(first_directory(r#"{"type":"a{sv}","data":[{}]}"#), None);
        assert!(!valid_id("../x") && !valid_id(""));
    }
}
