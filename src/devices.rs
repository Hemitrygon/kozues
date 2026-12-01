//! つないでいるストレージ（USB メモリなど）の一覧と、マウント。
//! 一覧は `lsblk -P`、マウントは `udisksctl mount`（root 権限は要らない）を使う。

use std::path::{Path, PathBuf};
use std::process::Command;

/// ファイルシステムを持つ 1 つの区画（またはディスク）。
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// /dev/sda1 など。
    pub dev: String,
    pub label: String,
    /// マウントしている場所（なければ空）。
    pub mountpoints: Vec<PathBuf>,
    /// 取り外せる物（USB メモリ・SD カードなど）か。
    pub removable: bool,
    pub fstype: String,
    pub size: String,
}

impl Device {
    /// 表示用の名前（ラベル、なければ /dev の名前）。
    pub fn name(&self) -> String {
        if self.label.is_empty() {
            self.dev.rsplit('/').next().unwrap_or(&self.dev).to_string()
        } else {
            self.label.clone()
        }
    }
}

/// つないでいるストレージの一覧（スワップなど、開けない物は除く）。取り外せる物を先に。
pub fn list() -> Result<Vec<Device>, String> {
    let out = Command::new("lsblk")
        .args(["-P", "-o", "PATH,LABEL,MOUNTPOINTS,RM,HOTPLUG,TYPE,FSTYPE,SIZE"])
        .output()
        .map_err(|e| format!("lsblk を動かせません: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(parse_lsblk(&String::from_utf8_lossy(&out.stdout)))
}

/// `lsblk -P` の出力を読む。
pub fn parse_lsblk(text: &str) -> Vec<Device> {
    let mut v: Vec<Device> = text
        .lines()
        .filter_map(|line| {
            let f = parse_pairs(line);
            let get = |k: &str| f.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone()).unwrap_or_default();
            let fstype = get("FSTYPE");
            // ファイルシステムのない物（区画を持つディスクそのもの）・スワップ・暗号化の外側などは開けない。
            if fstype.is_empty() || fstype == "swap" || fstype == "crypto_LUKS" || fstype == "LVM2_member" {
                return None;
            }
            let mountpoints = get("MOUNTPOINTS")
                .split('\n')
                .filter(|m| m.starts_with('/'))
                .map(PathBuf::from)
                .collect();
            Some(Device {
                dev: get("PATH"),
                label: get("LABEL"),
                mountpoints,
                removable: get("RM") == "1" || get("HOTPLUG") == "1",
                fstype,
                size: get("SIZE"),
            })
        })
        .collect();
    v.sort_by_key(|d| !d.removable);
    v
}

/// `KEY="値" KEY2="値"` の並びを読む。値の中の `\xNN` は元の文字に戻す。
fn parse_pairs(line: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = line.trim();
    while let Some(eq) = rest.find("=\"") {
        let key = rest[..eq].trim().to_string();
        let after = &rest[eq + 2..];
        let Some(end) = after.find('"') else { break };
        out.push((key, unescape(&after[..end])));
        rest = &after[end + 1..];
    }
    out
}

fn unescape(s: &str) -> String {
    let mut bytes = Vec::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\'
            && i + 3 < b.len()
            && b[i + 1] == b'x'
            && let Some(hex) = s.get(i + 2..i + 4)
            && let Ok(n) = u8::from_str_radix(hex, 16)
        {
            bytes.push(n);
            i += 4;
            continue;
        }
        bytes.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// `dev` をマウントし、マウントした場所を返す（時間がかかるので、裏のスレッドから呼ぶ）。
pub fn mount(dev: &str) -> Result<PathBuf, String> {
    let out = Command::new("udisksctl")
        // 出力の文を英語にそろえる（「Mounted … at …」を読むため）。
        .env("LC_ALL", "C")
        .args(["mount", "--no-user-interaction", "-b", dev])
        .output()
        .map_err(|e| format!("udisksctl を動かせません: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(err.lines().find(|l| !l.trim().is_empty()).unwrap_or("失敗").trim().to_string());
    }
    // 「Mounted /dev/sda1 at /run/media/user/USB.」の形。
    parse_mounted(&text).ok_or_else(|| text.trim().to_string())
}

/// 安全に取り外す：`dev` と同じディスクの区画を全てアンマウントし、ディスクの電源を切る
/// （時間がかかるので、裏のスレッドから呼ぶ）。うまくいけば、ディスクの表示の名前を返す。
pub fn eject(dev: &str) -> Result<String, String> {
    let disk = crate::storage::disk_of(dev).ok_or_else(|| format!("ディスクが分かりません（{dev}）"))?;
    let devs = list()?;
    // システムの場所（/・/home・/boot など）を含むディスクは外さない（内蔵の物が取り外せる物に見えることがあるため）。
    const SYSTEM: &[&str] = &["/", "/home", "/boot", "/boot/efi", "/usr", "/var", "/opt"];
    if devs.iter().any(|d| {
        crate::storage::disk_of(&d.dev).as_deref() == Some(disk.as_str())
            && d.mountpoints.iter().any(|m| SYSTEM.iter().any(|s| m == Path::new(s)))
    }) {
        return Err("システムのディスクは取り外せません".into());
    }
    for d in devs.iter().filter(|d| !d.mountpoints.is_empty()) {
        if crate::storage::disk_of(&d.dev).as_deref() != Some(disk.as_str()) {
            continue;
        }
        // btrfs のサブボリュームのように同じ区画が何か所にもマウントされていると、1 回では全て外れないことがあるので、
        // マウントが残っている間は繰り返す（回数に上限）。
        for _ in 0..16 {
            udisksctl(&["unmount", "--no-user-interaction", "-b", &d.dev]).map_err(|e| {
                if e.to_ascii_lowercase().contains("busy") {
                    let at = d.mountpoints.first().map(|m| m.display().to_string()).unwrap_or_default();
                    format!("使用中です（{at}）。ファイルやターミナルを閉じてください")
                } else {
                    e
                }
            })?;
            let still = list()?.into_iter().any(|x| x.dev == d.dev && !x.mountpoints.is_empty());
            if !still {
                break;
            }
        }
    }
    // まだどこかにマウントが残っていれば、電源は切らない。
    if let Some(left) = list()?.into_iter().find(|x| crate::storage::disk_of(&x.dev).as_deref() == Some(disk.as_str()) && !x.mountpoints.is_empty()) {
        let at = left.mountpoints.first().map(|m| m.display().to_string()).unwrap_or_default();
        return Err(format!("アンマウントできない場所があります（{at}）"));
    }
    let disk_dev = format!("/dev/{disk}");
    udisksctl(&["power-off", "--no-user-interaction", "-b", &disk_dev])
        .map_err(|e| format!("アンマウントできましたが、電源を切れません（{e}）"))?;
    Ok(disk)
}

/// udisksctl を動かし、失敗したらエラーの最初の行を返す。
fn udisksctl(args: &[&str]) -> Result<(), String> {
    let out = Command::new("udisksctl")
        .env("LC_ALL", "C")
        .args(args)
        .output()
        .map_err(|e| format!("udisksctl を動かせません: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    Err(err.lines().find(|l| !l.trim().is_empty()).unwrap_or("失敗").trim().to_string())
}

fn parse_mounted(text: &str) -> Option<PathBuf> {
    let at = text.find(" at ")?;
    let t = text[at + 4..].trim();
    let p = t.strip_suffix('.').unwrap_or(t);
    p.starts_with('/').then(|| PathBuf::from(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lsblk() {
        let text = r#"PATH="/dev/sda" LABEL="" MOUNTPOINTS="" RM="1" HOTPLUG="1" TYPE="disk" FSTYPE="" SIZE="7.5G"
PATH="/dev/sda1" LABEL="MY\x20STICK" MOUNTPOINTS="/run/media/u/MY\x20STICK" RM="1" HOTPLUG="1" TYPE="part" FSTYPE="vfat" SIZE="7.5G"
PATH="/dev/zram0" LABEL="zram0" MOUNTPOINTS="[SWAP]" RM="0" HOTPLUG="0" TYPE="disk" FSTYPE="swap" SIZE="8G"
PATH="/dev/nvme0n1p3" LABEL="root" MOUNTPOINTS="/home\x0a/" RM="0" HOTPLUG="0" TYPE="part" FSTYPE="btrfs" SIZE="900G"
PATH="/dev/sdb1" LABEL="" MOUNTPOINTS="" RM="0" HOTPLUG="1" TYPE="part" FSTYPE="exfat" SIZE="64G""#;
        let v = parse_lsblk(text);
        assert_eq!(v.len(), 3, "ディスクそのものとスワップは除く");
        assert_eq!(v[0].label, "MY STICK");
        assert_eq!(v[0].mountpoints, vec![PathBuf::from("/run/media/u/MY STICK")]);
        assert!(v[0].removable);
        assert_eq!(v[1].dev, "/dev/sdb1");
        assert!(v[1].mountpoints.is_empty());
        assert_eq!(v[1].name(), "sdb1");
        assert_eq!(v[2].mountpoints, vec![PathBuf::from("/home"), PathBuf::from("/")]);
        assert!(!v[2].removable);
    }

    #[test]
    fn mounted() {
        assert_eq!(parse_mounted("Mounted /dev/sda1 at /run/media/u/USB.\n"), Some(PathBuf::from("/run/media/u/USB")));
        assert_eq!(parse_mounted("nope"), None);
    }
}
