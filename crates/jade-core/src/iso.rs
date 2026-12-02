//! A minimal ISO 9660 image writer (with Joliet names), for the small answer
//! disks Jade attaches to unattended installs. One flat directory, a few small
//! files: nothing more is needed, so nothing more is implemented.

const SECTOR: usize = 2048;

/// Build an ISO image holding `files` (name, contents) in its root directory.
/// Names keep their case through Joliet; the ISO 9660 names are upper-cased.
pub fn build(volume_id: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
    // Layout (sectors): 0-15 system area, 16 primary descriptor, 17 Joliet
    // descriptor, 18 terminator, 19/20 primary L/M path tables, 21/22 Joliet
    // path tables, 23 primary root directory, 24 Joliet root directory, then
    // file data.
    const PVD: usize = 16;
    const SVD: usize = 17;
    const TERM: usize = 18;
    const PT_L: u32 = 19;
    const PT_M: u32 = 20;
    const JPT_L: u32 = 21;
    const JPT_M: u32 = 22;
    const ROOT: u32 = 23;
    const JROOT: u32 = 24;

    let mut extents = Vec::new();
    let mut next = 25u32;
    for (_, data) in files {
        extents.push(next);
        next += sectors(data.len()).max(1) as u32;
    }
    let total = next as usize;
    let mut img = vec![0u8; total * SECTOR];

    let primary_names: Vec<Vec<u8>> = files.iter().map(|(n, _)| format!("{};1", iso_name(n)).into_bytes()).collect();
    let joliet_names: Vec<Vec<u8>> = files.iter().map(|(n, _)| ucs2(n)).collect();

    let root = directory(ROOT, files, &extents, &primary_names);
    let jroot = directory(JROOT, files, &extents, &joliet_names);
    assert!(root.len() <= SECTOR && jroot.len() <= SECTOR, "answer disk directory too large");
    put(&mut img, ROOT as usize * SECTOR, &root);
    put(&mut img, JROOT as usize * SECTOR, &jroot);

    put(&mut img, PT_L as usize * SECTOR, &path_table(ROOT, false));
    put(&mut img, PT_M as usize * SECTOR, &path_table(ROOT, true));
    put(&mut img, JPT_L as usize * SECTOR, &path_table(JROOT, false));
    put(&mut img, JPT_M as usize * SECTOR, &path_table(JROOT, true));

    put(&mut img, PVD * SECTOR, &descriptor(false, volume_id, total as u32, (PT_L, PT_M), ROOT));
    put(&mut img, SVD * SECTOR, &descriptor(true, volume_id, total as u32, (JPT_L, JPT_M), JROOT));
    let mut term = vec![255u8];
    term.extend_from_slice(b"CD001\x01");
    put(&mut img, TERM * SECTOR, &term);

    for ((_, data), lba) in files.iter().zip(&extents) {
        put(&mut img, *lba as usize * SECTOR, data);
    }
    img
}

fn sectors(len: usize) -> usize {
    len.div_ceil(SECTOR)
}

fn put(img: &mut [u8], at: usize, bytes: &[u8]) {
    img[at..at + bytes.len()].copy_from_slice(bytes);
}

/// An ISO 9660 level 2 file name: upper case, d-characters only.
fn iso_name(name: &str) -> String {
    let up: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' { c.to_ascii_uppercase() } else { '_' })
        .collect();
    up.chars().take(30).collect()
}

fn ucs2(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_be_bytes).collect()
}

fn both16(v: u16) -> [u8; 4] {
    let mut b = [0u8; 4];
    b[..2].copy_from_slice(&v.to_le_bytes());
    b[2..].copy_from_slice(&v.to_be_bytes());
    b
}

fn both32(v: u32) -> [u8; 8] {
    let mut b = [0u8; 8];
    b[..4].copy_from_slice(&v.to_le_bytes());
    b[4..].copy_from_slice(&v.to_be_bytes());
    b
}

/// 2026-01-01 00:00:00 UTC, so images are reproducible.
const DATE7: [u8; 7] = [126, 1, 1, 0, 0, 0, 0];
const DATE17: &[u8; 17] = b"2026010100000000\0";

fn record(lba: u32, size: u32, dir: bool, name: &[u8]) -> Vec<u8> {
    let mut r = vec![0u8; 33];
    r[1] = 0;
    r[2..10].copy_from_slice(&both32(lba));
    r[10..18].copy_from_slice(&both32(size));
    r[18..25].copy_from_slice(&DATE7);
    r[25] = if dir { 2 } else { 0 };
    r[28..32].copy_from_slice(&both16(1));
    r[32] = name.len() as u8;
    r.extend_from_slice(name);
    if r.len() % 2 == 1 {
        r.push(0);
    }
    r[0] = r.len() as u8;
    r
}

fn directory(self_lba: u32, files: &[(&str, &[u8])], extents: &[u32], names: &[Vec<u8>]) -> Vec<u8> {
    let mut d = record(self_lba, SECTOR as u32, true, &[0]);
    d.extend(record(self_lba, SECTOR as u32, true, &[1]));
    for (((_, data), lba), name) in files.iter().zip(extents).zip(names) {
        d.extend(record(*lba, data.len() as u32, false, name));
    }
    d
}

fn path_table(root: u32, big_endian: bool) -> Vec<u8> {
    let mut t = vec![1u8, 0];
    t.extend_from_slice(&if big_endian { root.to_be_bytes() } else { root.to_le_bytes() });
    t.extend_from_slice(&if big_endian { 1u16.to_be_bytes() } else { 1u16.to_le_bytes() });
    t.extend_from_slice(&[0, 0]);
    t
}

fn descriptor(joliet: bool, volume_id: &str, total: u32, (pt_l, pt_m): (u32, u32), root: u32) -> Vec<u8> {
    let mut d = vec![0u8; SECTOR];
    d[0] = if joliet { 2 } else { 1 };
    d[1..6].copy_from_slice(b"CD001");
    d[6] = 1;
    let text = |field: &mut [u8], s: &str| {
        if joliet {
            // UCS-2 big endian, padded with UCS-2 spaces.
            for pair in field.chunks_mut(2) {
                if let [hi, lo] = pair {
                    (*hi, *lo) = (0, b' ');
                } else {
                    pair.fill(0);
                }
            }
            let enc = ucs2(s);
            let n = enc.len().min(field.len());
            field[..n].copy_from_slice(&enc[..n]);
        } else {
            field.fill(b' ');
            let up = s.to_ascii_uppercase();
            let n = up.len().min(field.len());
            field[..n].copy_from_slice(&up.as_bytes()[..n]);
        }
    };
    text(&mut d[8..40], "");
    text(&mut d[40..72], volume_id);
    d[80..88].copy_from_slice(&both32(total));
    if joliet {
        d[88..91].copy_from_slice(b"%/E"); // UCS-2 level 3
    }
    d[120..124].copy_from_slice(&both16(1));
    d[124..128].copy_from_slice(&both16(1));
    d[128..132].copy_from_slice(&both16(SECTOR as u16));
    d[132..140].copy_from_slice(&both32(10));
    d[140..144].copy_from_slice(&pt_l.to_le_bytes());
    d[148..152].copy_from_slice(&pt_m.to_be_bytes());
    let r = record(root, SECTOR as u32, true, &[0]);
    d[156..156 + r.len()].copy_from_slice(&r);
    text(&mut d[190..318], "");
    text(&mut d[318..446], "");
    text(&mut d[446..574], "");
    text(&mut d[574..702], "JADE");
    text(&mut d[702..739], "");
    text(&mut d[739..776], "");
    text(&mut d[776..813], "");
    d[813..830].copy_from_slice(DATE17);
    d[830..847].copy_from_slice(DATE17);
    d[847..864].copy_from_slice(b"0000000000000000\0");
    d[864..881].copy_from_slice(b"0000000000000000\0");
    d[881] = 1;
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_a_readable_image() {
        let xml = b"<unattend/>";
        let big = vec![b'x'; 5000];
        let img = build("JADE", &[("autounattend.xml", xml), ("jade-setup.ps1", &big)]);
        assert_eq!(img.len() % SECTOR, 0);
        assert_eq!(&img[16 * SECTOR + 1..16 * SECTOR + 6], b"CD001");
        assert_eq!(img[17 * SECTOR], 2, "Joliet descriptor");
        assert_eq!(img[18 * SECTOR], 255, "terminator");
        // Files: one sector, then three.
        assert_eq!(&img[25 * SECTOR..25 * SECTOR + xml.len()], xml);
        assert_eq!(img.len(), (25 + 1 + 3) * SECTOR);
        // The Joliet root names the file with its case intact.
        let jroot = &img[24 * SECTOR..25 * SECTOR];
        let needle = ucs2("autounattend.xml");
        assert!(jroot.windows(needle.len()).any(|w| w == needle.as_slice()));
        assert_eq!(build("JADE", &[("a.txt", b"1")]), build("JADE", &[("a.txt", b"1")]), "reproducible");
    }

    /// Cross-check with a real ISO reader when one is installed.
    #[test]
    fn isoinfo_reads_it() {
        let Ok(out) = std::process::Command::new("isoinfo").arg("--version").output() else { return };
        if !out.status.success() && out.stderr.is_empty() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.iso");
        std::fs::write(&path, build("JADE", &[("autounattend.xml", b"<unattend/>"), ("jade-setup.ps1", b"x")]))
            .unwrap();
        let l = std::process::Command::new("isoinfo").args(["-J", "-l", "-i"]).arg(&path).output().unwrap();
        let listing = String::from_utf8_lossy(&l.stdout);
        assert!(listing.contains("autounattend.xml") && listing.contains("jade-setup.ps1"), "{listing}");
        let x = std::process::Command::new("isoinfo")
            .args(["-J", "-x", "/autounattend.xml", "-i"])
            .arg(&path)
            .output()
            .unwrap();
        assert_eq!(x.stdout, b"<unattend/>");
    }
}
