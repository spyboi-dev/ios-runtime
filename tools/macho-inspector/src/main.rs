//! `macho-inspector`: print the structure of a 64-bit Mach-O file.

use macho_parser::parse;
use std::env;
use std::fs;
use std::process::ExitCode;

fn prot_string(prot: u32) -> String {
    let mut s = String::new();
    s.push(if prot & 0x1 != 0 { 'r' } else { '-' });
    s.push(if prot & 0x2 != 0 { 'w' } else { '-' });
    s.push(if prot & 0x4 != 0 { 'x' } else { '-' });
    s
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let Some(path) = args.get(1) else {
        eprintln!("usage: macho-inspector <path-to-macho>");
        return ExitCode::from(2);
    };
    let data = match fs::read(path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("cannot read {path}: {e}");
            return ExitCode::from(1);
        }
    };
    let image = match parse(&data) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("parse error: {e}");
            return ExitCode::from(1);
        }
    };
    println!("file: {path}");
    println!("architecture: {}", image.architecture);
    println!("file type: {}", image.file_type);
    println!("load commands: {}", image.load_command_kinds.len());
    if let Some(entry) = image.entry_offset {
        println!("entry offset: 0x{entry:x}");
    }
    if let Some(uuid) = image.uuid {
        let hex: String = uuid.iter().map(|b| format!("{b:02x}")).collect();
        println!("uuid: {hex}");
    }
    if let Some(t) = &image.exports_trie {
        println!("exports trie: offset {} size {}", t.offset, t.size);
    }
    if let Some(f) = &image.chained_fixups {
        println!("chained fixups: offset {} size {}", f.offset, f.size);
    }
    println!("segments: {}", image.segments.len());
    for seg in &image.segments {
        println!(
            "  {} vmaddr 0x{:x} vmsize 0x{:x} fileoff {} filesize {} initprot {} maxprot {}",
            seg.name,
            seg.vmaddr,
            seg.vmsize,
            seg.fileoff,
            seg.filesize,
            prot_string(seg.initprot),
            prot_string(seg.maxprot)
        );
        for sec in &seg.sections {
            println!(
                "    {} addr 0x{:x} size 0x{:x} offset {}",
                sec.name, sec.addr, sec.size, sec.offset
            );
        }
    }
    println!("dependencies: {}", image.dependencies.len());
    for dep in &image.dependencies {
        let kind = if dep.weak { "weak" } else { "load" };
        println!("  [{kind}] {}", dep.name);
    }
    if !image.rpaths.is_empty() {
        println!("rpaths: {}", image.rpaths.len());
        for r in &image.rpaths {
            println!("  {r}");
        }
    }
    ExitCode::SUCCESS
}
