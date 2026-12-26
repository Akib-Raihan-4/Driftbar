//! Gives driftbar.exe its icon, version details and manifest.
//!
//! The usual way needs a resource compiler, which comes with Visual Studio or
//! MinGW but not with Rust. The format is simple, so this writes the object
//! file itself, and `cargo build` is all anyone needs.

use std::path::Path;

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges>
    <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
  </requestedPrivileges></security></trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1"><application>
    <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
  </application></compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3"><windowsSettings>
    <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true</dpiAware>
    <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
  </windowsSettings></application>
</assembly>
"#;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/driftbar.ico");
    let var = |n: &str| std::env::var(n).unwrap_or_default();
    if var("CARGO_CFG_TARGET_OS") != "windows" || var("CARGO_CFG_TARGET_ARCH") != "x86_64" {
        return;
    }
    let mut kinds: Vec<(u32, Vec<Vec<u8>>)> = Vec::new();
    if let Ok(ico) = std::fs::read("assets/driftbar.ico") {
        let (pictures, group) = icon(&ico);
        kinds.push((3, pictures)); // RT_ICON
        kinds.push((14, vec![group])); // RT_GROUP_ICON
    }
    kinds.push((16, vec![version(&var("CARGO_PKG_VERSION"))])); // RT_VERSION
    kinds.push((24, vec![MANIFEST.as_bytes().to_vec()])); // RT_MANIFEST
    let to = Path::new(&var("OUT_DIR")).join("driftbar-res.o");
    std::fs::write(&to, object(&kinds)).expect("could not write the resources");
    println!("cargo:rustc-link-arg-bins={}", to.display());
}

/// An .ico file keeps its pictures in one piece; a program keeps each apart, with a list of them.
fn icon(b: &[u8]) -> (Vec<Vec<u8>>, Vec<u8>) {
    let u32at = |p: usize| u32::from_le_bytes(b[p..p + 4].try_into().unwrap()) as usize;
    let n = u16::from_le_bytes([b[4], b[5]]) as usize;
    let mut group = b[..6].to_vec();
    let mut pictures = Vec::new();
    for i in 0..n {
        let e = 6 + i * 16;
        group.extend(&b[e..e + 12]);
        group.extend((i as u16 + 1).to_le_bytes());
        pictures.push(b[u32at(e + 12)..u32at(e + 12) + u32at(e + 8)].to_vec());
    }
    (pictures, group)
}

fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(|c| c.to_le_bytes()).collect()
}

/// One block of a version resource: its length, its value and the blocks in it.
fn block(name: &str, value: &[u8], text: bool, inner: &[Vec<u8>]) -> Vec<u8> {
    let pad = |v: &mut Vec<u8>| v.resize(v.len().div_ceil(4) * 4, 0);
    let count = if text { value.len() / 2 } else { value.len() };
    let mut v = vec![0, 0];
    v.extend((count as u16).to_le_bytes());
    v.extend((text as u16).to_le_bytes());
    v.extend(wide(name));
    pad(&mut v);
    v.extend(value);
    for i in inner {
        pad(&mut v);
        v.extend(i);
    }
    let len = v.len() as u16;
    v[..2].copy_from_slice(&len.to_le_bytes());
    v
}

fn version(v: &str) -> Vec<u8> {
    let n: Vec<u32> = v.split('.').map(|p| p.parse().unwrap_or(0)).collect();
    let (hi, lo) = (n[0] << 16 | n[1], n[2] << 16);
    let fixed: Vec<u8> = [0xFEEF04BD, 0x10000, hi, lo, hi, lo, 0x3F, 0, 0x40004, 1, 0, 0, 0].iter().flat_map(|d: &u32| d.to_le_bytes()).collect();
    let text: Vec<Vec<u8>> = [
        ("FileDescription", "Driftbar"), // the name Task Manager shows
        ("ProductName", "Driftbar"),
        ("OriginalFilename", "driftbar.exe"),
        ("FileVersion", v),
        ("ProductVersion", v),
        ("LegalCopyright", "MIT licence"),
    ]
    .iter()
    .map(|(k, s)| block(k, &wide(s), true, &[]))
    .collect();
    let strings = block("StringFileInfo", &[], true, &[block("040904B0", &[], true, &text)]);
    let langs = block("VarFileInfo", &[], true, &[block("Translation", &[0x09, 0x04, 0xB0, 0x04], false, &[])]);
    block("VS_VERSION_INFO", &fixed, false, &[strings, langs])
}

/// A COFF object with one `.rsrc` section: three levels of lists (kind, number, language), then the data.
fn object(kinds: &[(u32, Vec<Vec<u8>>)]) -> Vec<u8> {
    let list = |n: usize| {
        let mut v = vec![0u8; 14];
        v.extend((n as u16).to_le_bytes());
        v
    };
    let total: usize = kinds.iter().map(|k| k.1.len()).sum();
    let level2 = 16 + 8 * kinds.len();
    let level3 = level2 + kinds.iter().map(|k| 16 + 8 * k.1.len()).sum::<usize>();
    let entries = level3 + 24 * total;
    let data = (entries + 16 * total).div_ceil(8) * 8;

    let (mut one, mut two, mut three, mut four, mut bytes) = (list(kinds.len()), Vec::new(), Vec::new(), Vec::new(), Vec::<u8>::new());
    let mut fix = Vec::new();
    let mut k = 0;
    for (kind, items) in kinds {
        one.extend(kind.to_le_bytes());
        one.extend(((level2 + two.len()) as u32 | 0x8000_0000).to_le_bytes());
        two.extend(list(items.len()));
        for (i, item) in items.iter().enumerate() {
            two.extend((i as u32 + 1).to_le_bytes());
            two.extend(((level3 + three.len()) as u32 | 0x8000_0000).to_le_bytes());
            three.extend(list(1));
            three.extend(0x409u32.to_le_bytes());
            three.extend(((entries + 16 * k) as u32).to_le_bytes());
            fix.push((entries + 16 * k) as u32);
            four.extend(((data + bytes.len()) as u32).to_le_bytes());
            four.extend((item.len() as u32).to_le_bytes());
            four.extend([0u8; 8]);
            bytes.extend(item);
            bytes.resize(bytes.len().div_ceil(8) * 8, 0);
            k += 1;
        }
    }
    let mut section = [one, two, three, four].concat();
    section.resize(data, 0);
    section.extend(bytes);

    let mut o: Vec<u8> = Vec::new();
    let relocs = 60 + section.len() as u32;
    let symbols = relocs + 10 * fix.len() as u32;
    o.extend(0x8664u16.to_le_bytes());
    o.extend(1u16.to_le_bytes());
    o.extend(0u32.to_le_bytes());
    o.extend(symbols.to_le_bytes());
    o.extend(1u32.to_le_bytes());
    o.extend([0u8; 4]);
    o.extend(b".rsrc\0\0\0");
    for v in [0, 0, section.len() as u32, 60, relocs, 0] {
        o.extend(v.to_le_bytes());
    }
    o.extend((fix.len() as u16).to_le_bytes());
    o.extend(0u16.to_le_bytes());
    o.extend(0x4000_0040u32.to_le_bytes()); // initialised data, readable
    o.extend(section);
    for at in fix {
        // The linker turns places in this section into places in the program.
        o.extend(at.to_le_bytes());
        o.extend(0u32.to_le_bytes());
        o.extend(3u16.to_le_bytes()); // IMAGE_REL_AMD64_ADDR32NB
    }
    o.extend(b".rsrc\0\0\0");
    o.extend(0u32.to_le_bytes());
    o.extend(1u16.to_le_bytes());
    o.extend(0u16.to_le_bytes());
    o.extend([3, 0]); // static
    o.extend(4u32.to_le_bytes()); // no string table
    o
}
