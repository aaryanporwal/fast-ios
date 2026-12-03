//! Mach-O reading, in-process: the dylibs a binary links, its
//! `__TEXT,__entitlements` section (Xcode's simulator entitlements) and the
//! entitlements in its code signature. Thin and fat (universal) binaries
//! both work; a fat binary reports the union of its slices.
//!
//! Only the header, the load commands and the few byte ranges they point to
//! are read from disk, never the whole file.

use std::collections::BTreeSet;
use std::fs::File;
use std::path::Path;

use object::macho::{self, MachHeader32, MachHeader64};
use object::read::macho::{FatArch, LoadCommandVariant, MachHeader, MachOFatFile32, MachOFatFile64, Section, Segment};
use object::read::{ReadCache, ReadRef};
use object::{Endianness, FileKind};

/// `CSMAGIC_EMBEDDED_SIGNATURE`: the SuperBlob LC_CODE_SIGNATURE points to.
const CSMAGIC_EMBEDDED_SIGNATURE: u32 = 0xfade_0cc0;
/// `CSMAGIC_EMBEDDED_ENTITLEMENTS`: an XML plist.
const CSMAGIC_EMBEDDED_ENTITLEMENTS: u32 = 0xfade_7171;
/// `CSMAGIC_EMBEDDED_DER_ENTITLEMENTS`: the same dictionary, DER-encoded.
const CSMAGIC_EMBEDDED_DER_ENTITLEMENTS: u32 = 0xfade_7172;

/// What one binary says about itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BinaryInfo {
    /// Install names of every linked dylib (`LC_LOAD_DYLIB`,
    /// `LC_LOAD_WEAK_DYLIB`, `LC_REEXPORT_DYLIB`, `LC_LAZY_LOAD_DYLIB`,
    /// `LC_LOAD_UPWARD_DYLIB`), in load order, without duplicates.
    pub dylibs: Vec<String>,
    /// The `__TEXT,__entitlements` section, trailing NULs dropped.
    pub entitlements_section: Option<Vec<u8>>,
    /// The XML entitlements blob of the code signature.
    pub signature_entitlements: Option<Vec<u8>>,
    /// The DER entitlements blob of the code signature.
    pub signature_der_entitlements: Option<Vec<u8>>,
}

impl BinaryInfo {
    /// System frameworks among the linked dylibs (`/System/Library/Frameworks/X.framework/…` -> X).
    pub fn system_frameworks(&self) -> BTreeSet<String> {
        self.dylibs.iter().filter_map(|d| system_framework(d)).collect()
    }

    /// Top-level entitlement keys from the section and the signature.
    pub fn entitlement_keys(&self) -> BTreeSet<String> {
        let mut keys = BTreeSet::new();
        for xml in [&self.signature_entitlements, &self.entitlements_section].into_iter().flatten() {
            keys.extend(plist_keys(xml));
        }
        if let Some(der) = &self.signature_der_entitlements {
            keys.extend(der_entitlement_keys(der));
        }
        keys
    }

    fn merge(&mut self, other: BinaryInfo) {
        for d in other.dylibs {
            if !self.dylibs.contains(&d) {
                self.dylibs.push(d);
            }
        }
        merge_bytes(&mut self.entitlements_section, other.entitlements_section);
        merge_bytes(&mut self.signature_entitlements, other.signature_entitlements);
        merge_bytes(&mut self.signature_der_entitlements, other.signature_der_entitlements);
    }
}

fn merge_bytes(into: &mut Option<Vec<u8>>, other: Option<Vec<u8>>) {
    if into.is_none() {
        *into = other;
    }
}

/// The framework name in an install name under `/System/Library/Frameworks/`.
pub fn system_framework(install_name: &str) -> Option<String> {
    let at = install_name.find("/System/Library/Frameworks/")?;
    let rest = &install_name[at + "/System/Library/Frameworks/".len()..];
    let end = rest.find(".framework/")?;
    Some(rest[..end].to_string())
}

/// Reads a binary from disk. None when it is missing or not Mach-O.
pub fn read_file(path: &Path) -> Option<BinaryInfo> {
    let file = File::open(path).ok()?;
    let cache = ReadCache::new(file);
    match FileKind::parse(&cache).ok()? {
        FileKind::MachOFat32 => read_fat(MachOFatFile32::parse(&cache).ok()?.arches(), |o, s| read(cache.range(o, s))),
        FileKind::MachOFat64 => read_fat(MachOFatFile64::parse(&cache).ok()?.arches(), |o, s| read(cache.range(o, s))),
        _ => read(&cache),
    }
}

/// Reads a Mach-O (thin or fat) from any [`ReadRef`]: a byte slice, or a
/// file through [`ReadCache`].
pub fn read<'data, R: ReadRef<'data>>(data: R) -> Option<BinaryInfo> {
    match FileKind::parse(data).ok()? {
        FileKind::MachO32 => read_thin::<MachHeader32<Endianness>, R>(data, 0),
        FileKind::MachO64 => read_thin::<MachHeader64<Endianness>, R>(data, 0),
        FileKind::MachOFat32 => read_fat(MachOFatFile32::parse(data).ok()?.arches(), |o, s| slice(data, o, s)),
        FileKind::MachOFat64 => read_fat(MachOFatFile64::parse(data).ok()?.arches(), |o, s| slice(data, o, s)),
        _ => None,
    }
}

/// One slice of a fat binary, read as a thin binary.
fn slice<'data, R: ReadRef<'data>>(data: R, offset: u64, size: u64) -> Option<BinaryInfo> {
    let bytes = data.read_bytes_at(offset, size).ok()?;
    match FileKind::parse(bytes).ok()? {
        FileKind::MachO32 => read_thin::<MachHeader32<Endianness>, _>(bytes, 0),
        FileKind::MachO64 => read_thin::<MachHeader64<Endianness>, _>(bytes, 0),
        _ => None,
    }
}

/// The union of every slice; `read_slice(offset, size)` reads one.
fn read_fat<A: FatArch>(arches: &[A], read_slice: impl Fn(u64, u64) -> Option<BinaryInfo>) -> Option<BinaryInfo> {
    let mut out: Option<BinaryInfo> = None;
    for arch in arches {
        let Some(info) = read_slice(arch.offset().into(), arch.size().into()) else { continue };
        match &mut out {
            Some(o) => o.merge(info),
            None => out = Some(info),
        }
    }
    out
}

fn read_thin<'data, Mach: MachHeader<Endian = Endianness>, R: ReadRef<'data>>(
    data: R,
    offset: u64,
) -> Option<BinaryInfo> {
    let header = Mach::parse(data, offset).ok()?;
    let endian = header.endian().ok()?;
    let mut commands = header.load_commands(endian, data, offset).ok()?;
    let mut info = BinaryInfo::default();
    while let Ok(Some(command)) = commands.next() {
        match command.variant() {
            Ok(LoadCommandVariant::Dylib(dylib)) => {
                if let Ok(name) = command.string(endian, dylib.dylib.name) {
                    let name = String::from_utf8_lossy(name).into_owned();
                    if !info.dylibs.contains(&name) {
                        info.dylibs.push(name);
                    }
                }
            }
            Ok(LoadCommandVariant::Segment32(segment, section_data)) => {
                if let Some(bytes) = entitlements_section(segment, endian, section_data, data, offset) {
                    info.entitlements_section = Some(bytes);
                }
            }
            Ok(LoadCommandVariant::Segment64(segment, section_data)) => {
                if let Some(bytes) = entitlements_section(segment, endian, section_data, data, offset) {
                    info.entitlements_section = Some(bytes);
                }
            }
            Ok(LoadCommandVariant::LinkeditData(linkedit)) if command.cmd() == macho::LC_CODE_SIGNATURE => {
                let off = offset + u64::from(linkedit.dataoff.get(endian));
                let size = u64::from(linkedit.datasize.get(endian));
                if let Ok(blob) = data.read_bytes_at(off, size) {
                    let (xml, der) = signature_entitlements(blob);
                    info.signature_entitlements = xml;
                    info.signature_der_entitlements = der;
                }
            }
            _ => {}
        }
    }
    Some(info)
}

fn entitlements_section<'data, S: Segment<Endian = Endianness>, R: ReadRef<'data>>(
    segment: &S,
    endian: Endianness,
    section_data: &'data [u8],
    data: R,
    base: u64,
) -> Option<Vec<u8>> {
    if segment.name() != b"__TEXT" {
        return None;
    }
    let sections = segment.sections(endian, section_data).ok()?;
    let section = sections.iter().find(|s| s.name() == b"__entitlements")?;
    let off = base + u64::from(section.offset(endian));
    let size: u64 = section.size(endian).into();
    let bytes = data.read_bytes_at(off, size).ok()?;
    let end = bytes.iter().rposition(|b| *b != 0).map(|i| i + 1).unwrap_or(0);
    (end > 0).then(|| bytes[..end].to_vec())
}

fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    bytes.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// The XML and DER entitlements blobs (payloads, without their 8-byte blob
/// header) of an embedded signature SuperBlob.
pub fn signature_entitlements(superblob: &[u8]) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    let mut xml = None;
    let mut der = None;
    if be32(superblob, 0) != Some(CSMAGIC_EMBEDDED_SIGNATURE) {
        return (None, None);
    }
    let count = be32(superblob, 8).unwrap_or(0) as usize;
    for i in 0..count.min(64) {
        let Some(offset) = be32(superblob, 12 + i * 8 + 4).map(|o| o as usize) else { break };
        let (Some(magic), Some(length)) = (be32(superblob, offset), be32(superblob, offset + 4)) else { continue };
        let Some(payload) = superblob.get(offset + 8..offset + length as usize) else { continue };
        match magic {
            CSMAGIC_EMBEDDED_ENTITLEMENTS => xml = Some(payload.to_vec()),
            CSMAGIC_EMBEDDED_DER_ENTITLEMENTS => der = Some(payload.to_vec()),
            _ => {}
        }
    }
    (xml, der)
}

/// Top-level keys of a plist found in `bytes` (from its `<?xml` or `<plist`
/// on; binary plists are read as they are).
pub fn plist_keys(bytes: &[u8]) -> BTreeSet<String> {
    plist_dict(bytes).map(|d| d.keys().cloned().collect()).unwrap_or_default()
}

/// The dictionary in `bytes`, if there is one.
pub fn plist_dict(bytes: &[u8]) -> Option<plist::Dictionary> {
    if bytes.is_empty() {
        return None;
    }
    let start =
        if bytes.starts_with(b"bplist") { 0 } else { find(bytes, b"<?xml").or_else(|| find(bytes, b"<plist"))? };
    let end = bytes.iter().rposition(|b| *b != 0).map(|i| i + 1)?;
    plist::from_bytes::<plist::Value>(bytes.get(start..end)?).ok()?.into_dictionary()
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// One DER TLV: (tag, contents, rest).
fn der_tlv(bytes: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let tag = *bytes.first()?;
    let first = *bytes.get(1)?;
    let (len, header) = if first & 0x80 == 0 {
        (first as usize, 2)
    } else {
        let n = (first & 0x7f) as usize;
        if n == 0 || n > 4 {
            return None;
        }
        let mut len = 0usize;
        for i in 0..n {
            len = (len << 8) | *bytes.get(2 + i)? as usize;
        }
        (len, 2 + n)
    };
    let contents = bytes.get(header..header + len)?;
    Some((tag, contents, &bytes[header + len..]))
}

/// Top-level keys of DER entitlements: `[APPLICATION 16] { INTEGER 1,
/// [CONTEXT 16] { SEQUENCE { UTF8String key, value }, … } }`.
pub fn der_entitlement_keys(der: &[u8]) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    let Some((0x70, outer, _)) = der_tlv(der) else { return keys };
    let mut rest = outer;
    while let Some((tag, contents, next)) = der_tlv(rest) {
        rest = next;
        if tag != 0xb0 {
            continue;
        }
        let mut entries = contents;
        while let Some((0x30, pair, after)) = der_tlv(entries) {
            entries = after;
            if let Some((0x0c, key, _)) = der_tlv(pair) {
                keys.insert(String::from_utf8_lossy(key).into_owned());
            }
        }
    }
    keys
}

#[cfg(test)]
pub(crate) mod testbin {
    //! Builds small Mach-O files for tests: no compiler needed, so the tests
    //! run on Linux too.

    pub const LC_SEGMENT_64: u32 = 0x19;
    pub const LC_LOAD_DYLIB: u32 = 0xc;
    pub const LC_LOAD_WEAK_DYLIB: u32 = 0x8000_0018;
    pub const LC_CODE_SIGNATURE: u32 = 0x1d;

    #[derive(Default)]
    pub struct Builder {
        pub dylibs: Vec<(u32, String)>,
        pub entitlements_section: Option<Vec<u8>>,
        pub signature: Option<Vec<u8>>,
    }

    fn pad8(v: &mut Vec<u8>) {
        while !v.len().is_multiple_of(8) {
            v.push(0);
        }
    }

    fn name16(s: &str) -> [u8; 16] {
        let mut b = [0u8; 16];
        b[..s.len()].copy_from_slice(s.as_bytes());
        b
    }

    impl Builder {
        pub fn dylib(mut self, path: &str) -> Self {
            self.dylibs.push((LC_LOAD_DYLIB, path.into()));
            self
        }
        pub fn weak_dylib(mut self, path: &str) -> Self {
            self.dylibs.push((LC_LOAD_WEAK_DYLIB, path.into()));
            self
        }
        pub fn section(mut self, bytes: &[u8]) -> Self {
            self.entitlements_section = Some(bytes.to_vec());
            self
        }
        pub fn signature(mut self, superblob: Vec<u8>) -> Self {
            self.signature = Some(superblob);
            self
        }

        /// A little-endian 64-bit arm64 executable.
        pub fn build(&self) -> Vec<u8> {
            let mut cmds: Vec<Vec<u8>> = Vec::new();
            // Placeholder offsets are patched once the command area size is known.
            for (cmd, path) in &self.dylibs {
                let mut c = Vec::new();
                let mut s = path.as_bytes().to_vec();
                s.push(0);
                let size = 24 + s.len();
                let size = size.div_ceil(8) * 8;
                c.extend(cmd.to_le_bytes());
                c.extend((size as u32).to_le_bytes());
                c.extend(24u32.to_le_bytes());
                c.extend(2u32.to_le_bytes());
                c.extend(0x10000u32.to_le_bytes());
                c.extend(0x10000u32.to_le_bytes());
                c.extend(s);
                pad8(&mut c);
                cmds.push(c);
            }
            let has_section = self.entitlements_section.is_some();
            let seg_size = 72 + if has_section { 80 } else { 0 };
            let sig_size = if self.signature.is_some() { 16 } else { 0 };
            let sizeofcmds: usize = cmds.iter().map(Vec::len).sum::<usize>() + seg_size + sig_size;
            let ncmds = cmds.len() + 1 + usize::from(self.signature.is_some());
            let data_start = 32 + sizeofcmds;
            let section_bytes = self.entitlements_section.clone().unwrap_or_default();
            let sig_start = data_start + section_bytes.len();
            let sig_start = sig_start.div_ceil(16) * 16;

            let mut out = Vec::new();
            out.extend(0xfeed_facfu32.to_le_bytes());
            out.extend(0x0100_000cu32.to_le_bytes());
            out.extend(0u32.to_le_bytes());
            out.extend(2u32.to_le_bytes());
            out.extend((ncmds as u32).to_le_bytes());
            out.extend((sizeofcmds as u32).to_le_bytes());
            out.extend(0u32.to_le_bytes());
            out.extend(0u32.to_le_bytes());
            // __TEXT segment
            out.extend(LC_SEGMENT_64.to_le_bytes());
            out.extend((seg_size as u32).to_le_bytes());
            out.extend(name16("__TEXT"));
            out.extend(0u64.to_le_bytes());
            out.extend(0x4000u64.to_le_bytes());
            out.extend(0u64.to_le_bytes());
            out.extend((data_start as u64 + section_bytes.len() as u64).to_le_bytes());
            out.extend(5u32.to_le_bytes());
            out.extend(5u32.to_le_bytes());
            out.extend((u32::from(has_section)).to_le_bytes());
            out.extend(0u32.to_le_bytes());
            if has_section {
                out.extend(name16("__entitlements"));
                out.extend(name16("__TEXT"));
                out.extend(0u64.to_le_bytes());
                out.extend((section_bytes.len() as u64).to_le_bytes());
                out.extend((data_start as u32).to_le_bytes());
                out.extend([0u8; 4 * 7]);
            }
            for c in &cmds {
                out.extend(c);
            }
            if let Some(sig) = &self.signature {
                out.extend(LC_CODE_SIGNATURE.to_le_bytes());
                out.extend(16u32.to_le_bytes());
                out.extend((sig_start as u32).to_le_bytes());
                out.extend((sig.len() as u32).to_le_bytes());
            }
            assert_eq!(out.len(), data_start);
            out.extend(&section_bytes);
            if let Some(sig) = &self.signature {
                out.resize(sig_start, 0);
                out.extend(sig);
            }
            out
        }
    }

    /// A SuperBlob holding the given (magic, payload) blobs.
    pub fn superblob(blobs: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let header = 12 + 8 * blobs.len();
        let mut body = Vec::new();
        let mut index = Vec::new();
        for (i, (magic, payload)) in blobs.iter().enumerate() {
            index.extend((i as u32 + 5).to_be_bytes());
            index.extend(((header + body.len()) as u32).to_be_bytes());
            body.extend(magic.to_be_bytes());
            body.extend(((payload.len() + 8) as u32).to_be_bytes());
            body.extend(payload);
        }
        let mut out = Vec::new();
        out.extend(0xfade_0cc0u32.to_be_bytes());
        out.extend(((header + body.len()) as u32).to_be_bytes());
        out.extend((blobs.len() as u32).to_be_bytes());
        out.extend(index);
        out.extend(body);
        out
    }

    /// A fat binary with these slices.
    pub fn fat(slices: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(0xcafe_babeu32.to_be_bytes());
        out.extend((slices.len() as u32).to_be_bytes());
        let mut offset = 0x1000usize;
        let mut placed = Vec::new();
        for s in slices {
            out.extend(0x0100_000cu32.to_be_bytes());
            out.extend(0u32.to_be_bytes());
            out.extend((offset as u32).to_be_bytes());
            out.extend((s.len() as u32).to_be_bytes());
            out.extend(12u32.to_be_bytes());
            placed.push(offset);
            offset = (offset + s.len()).div_ceil(0x1000) * 0x1000;
        }
        for (s, at) in slices.iter().zip(placed) {
            out.resize(at, 0);
            out.extend(s);
        }
        out
    }

    /// DER entitlements with these boolean keys.
    pub fn der(keys: &[&str]) -> Vec<u8> {
        fn tlv(tag: u8, contents: &[u8]) -> Vec<u8> {
            let mut v = vec![tag];
            if contents.len() < 0x80 {
                v.push(contents.len() as u8);
            } else {
                v.push(0x82);
                v.extend((contents.len() as u16).to_be_bytes());
            }
            v.extend(contents);
            v
        }
        let mut dict = Vec::new();
        for k in keys {
            let mut pair = tlv(0x0c, k.as_bytes());
            pair.extend(tlv(0x01, &[0xff]));
            dict.extend(tlv(0x30, &pair));
        }
        let mut outer = tlv(0x02, &[1]);
        outer.extend(tlv(0xb0, &dict));
        tlv(0x70, &outer)
    }
}

#[cfg(test)]
mod tests {
    use super::testbin::*;
    use super::*;

    const ENT_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>aps-environment</key><string>development</string><key>com.apple.developer.healthkit</key><true/></dict></plist>
"#;

    #[test]
    fn otool_fixture_lines_yield_system_frameworks_only() {
        let text = include_str!("../../../tests/FastIOSCoreTests/Fixtures/otool-L.txt");
        let names: BTreeSet<String> = text.lines().filter_map(system_framework).collect();
        assert_eq!(names, ["Foundation", "PhotosUI", "StoreKit"].map(String::from).into());
    }

    #[test]
    fn reads_linked_dylibs() {
        let bin = Builder::default()
            .dylib("/System/Library/Frameworks/Foundation.framework/Foundation")
            .weak_dylib("/System/Library/Frameworks/StoreKit.framework/StoreKit")
            .dylib("@rpath/Sample.debug.dylib")
            .dylib("/usr/lib/libSystem.B.dylib")
            .build();
        let info = read(bin.as_slice()).unwrap();
        assert_eq!(info.dylibs.len(), 4);
        assert_eq!(info.system_frameworks(), ["Foundation", "StoreKit"].map(String::from).into());
        assert!(info.entitlement_keys().is_empty());
    }

    /// The section Xcode writes for simulator builds (`-sectcreate __TEXT __entitlements`).
    #[test]
    fn reads_entitlements_section() {
        let mut section = ENT_XML.as_bytes().to_vec();
        section.extend([0u8; 7]);
        let bin = Builder::default().section(&section).build();
        let info = read(bin.as_slice()).unwrap();
        assert_eq!(info.entitlements_section.as_deref(), Some(ENT_XML.as_bytes()));
        assert_eq!(
            info.entitlement_keys(),
            ["aps-environment", "com.apple.developer.healthkit"].map(String::from).into()
        );
    }

    #[test]
    fn reads_signature_entitlements_xml_and_der() {
        let sig = superblob(&[
            (0xfade_0c02, vec![0u8; 20]),
            (0xfade_7171, ENT_XML.as_bytes().to_vec()),
            (0xfade_7172, der(&["com.apple.developer.associated-domains", "aps-environment"])),
        ]);
        let bin = Builder::default().dylib("/usr/lib/libSystem.B.dylib").signature(sig).build();
        let info = read(bin.as_slice()).unwrap();
        assert!(info.signature_entitlements.is_some());
        let keys = info.entitlement_keys();
        assert!(keys.contains("com.apple.developer.healthkit"));
        assert!(keys.contains("com.apple.developer.associated-domains"));
    }

    #[test]
    fn der_only_signature() {
        let sig = superblob(&[(0xfade_7172, der(&["com.apple.developer.siri"]))]);
        let info = read(Builder::default().signature(sig).build().as_slice()).unwrap();
        assert_eq!(info.entitlement_keys(), ["com.apple.developer.siri".to_string()].into());
    }

    #[test]
    fn fat_binaries_report_every_slice() {
        let a = Builder::default().dylib("/System/Library/Frameworks/Photos.framework/Photos").build();
        let b = Builder::default()
            .dylib("/System/Library/Frameworks/HealthKit.framework/HealthKit")
            .section(ENT_XML.as_bytes())
            .build();
        let info = read(fat(&[a, b]).as_slice()).unwrap();
        assert_eq!(info.system_frameworks(), ["HealthKit", "Photos"].map(String::from).into());
        assert!(info.entitlement_keys().contains("aps-environment"));
    }

    #[test]
    fn reads_from_disk_and_rejects_non_macho() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("bin");
        std::fs::write(&p, Builder::default().dylib("/System/Library/Frameworks/Speech.framework/Speech").build())
            .unwrap();
        assert_eq!(read_file(&p).unwrap().system_frameworks(), ["Speech".to_string()].into());
        std::fs::write(&p, b"#!/bin/sh\n").unwrap();
        assert!(read_file(&p).is_none());
        assert!(read_file(&dir.path().join("missing")).is_none());
    }

    #[test]
    fn garbage_signatures_are_ignored() {
        assert_eq!(signature_entitlements(&[0xfa, 0xde]), (None, None));
        let mut sb = superblob(&[(0xfade_7171, b"x".to_vec())]);
        sb.truncate(sb.len() - 3);
        assert_eq!(signature_entitlements(&sb).0, None);
        assert!(der_entitlement_keys(&[0x70, 0x85]).is_empty());
        assert!(plist_keys(b"no plist here").is_empty());
    }
}
