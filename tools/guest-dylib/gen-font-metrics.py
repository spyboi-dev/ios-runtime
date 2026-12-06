#!/usr/bin/env python3
"""Generate GuestFontMetrics.h from the runtime's embedded font.

The host text stack (crates/coregraphics, fontdue over
DejaVuSans.ttf) derives UIFont metrics from the face tables:
ascent/descent/line height from hhea, cap/x height from the
'H'/'x' glyph boxes, advances from hmtx. The guest UIFont in
GuestUIKit.m needs the same numbers in guest code, so this
script extracts them from the same TTF into a C header the
guest dylib compiles in. Advances cover U+0000..U+2FFF;
anything outside falls back to the .notdef advance.

Usage: gen-font-metrics.py <font.ttf> <out.h>
"""
import struct
import sys


def u16(data, off):
    return struct.unpack_from(">H", data, off)[0]


def i16(data, off):
    return struct.unpack_from(">h", data, off)[0]


def u32(data, off):
    return struct.unpack_from(">I", data, off)[0]


def tables(data):
    count = u16(data, 4)
    out = {}
    for i in range(count):
        off = 12 + i * 16
        tag = data[off:off + 4].decode("latin1")
        out[tag] = (u32(data, off + 8), u32(data, off + 12))
    return out


def cmap_format12(data, off):
    groups = u32(data, off + 12)
    mapping = {}
    for i in range(groups):
        goff = off + 16 + i * 12
        start, end, base = u32(data, goff), u32(data, goff + 4), u32(data, goff + 8)
        for cp in range(start, min(end, 0x2FFF) + 1):
            mapping[cp] = base + (cp - start)
    return mapping


def cmap_format4(data, off):
    seg_count = u16(data, off + 6) // 2
    end_off = off + 14
    start_off = end_off + 2 * seg_count + 2
    delta_off = start_off + 2 * seg_count
    range_off = delta_off + 2 * seg_count
    mapping = {}
    for i in range(seg_count):
        end = u16(data, end_off + 2 * i)
        start = u16(data, start_off + 2 * i)
        delta = i16(data, delta_off + 2 * i)
        ro = u16(data, range_off + 2 * i)
        if start == 0xFFFF:
            continue
        for cp in range(start, min(end, 0x2FFF) + 1):
            if ro == 0:
                gid = (cp + delta) & 0xFFFF
            else:
                glyph_off = range_off + 2 * i + ro + 2 * (cp - start)
                gid = u16(data, glyph_off)
                if gid != 0:
                    gid = (gid + delta) & 0xFFFF
            if gid:
                mapping[cp] = gid
    return mapping


def main():
    font_path, out_path = sys.argv[1], sys.argv[2]
    data = open(font_path, "rb").read()
    tab = tables(data)

    head_off, _ = tab["head"]
    units_per_em = u16(data, head_off + 18)

    hhea_off, _ = tab["hhea"]
    ascender = i16(data, hhea_off + 4)
    descender = i16(data, hhea_off + 6)
    line_gap = i16(data, hhea_off + 8)
    num_h_metrics = u16(data, hhea_off + 34)

    maxp_off, _ = tab["maxp"]
    num_glyphs = u16(data, maxp_off + 4)

    cap_height = 0
    x_height = 0
    if "OS/2" in tab:
        os2_off, os2_len = tab["OS/2"]
        version = u16(data, os2_off)
        if version >= 2 and os2_len >= 90:
            x_height = i16(data, os2_off + 86)
            cap_height = i16(data, os2_off + 88)

    hmtx_off, _ = tab["hmtx"]
    advances = []
    for gid in range(num_glyphs):
        if gid < num_h_metrics:
            advances.append(u16(data, hmtx_off + gid * 4))
        else:
            advances.append(advances[-1] if advances else 0)
    notdef = advances[0] if advances else units_per_em // 2

    cmap_off, _ = tab["cmap"]
    num_sub = u16(data, cmap_off + 2)
    mapping = {}
    for i in range(num_sub):
        platform = u16(data, cmap_off + 4 + i * 8)
        sub_off = cmap_off + u32(data, cmap_off + 8 + i * 8)
        fmt = u16(data, sub_off)
        if fmt == 12 and platform == 3:
            mapping = cmap_format12(data, sub_off)
            break
        if fmt == 4 and not mapping:
            mapping = cmap_format4(data, sub_off)

    # Glyph box heights for 'H' and 'x' match the host's
    # rasterized-height definition better than OS/2 fields;
    # fall back to OS/2 when loca/glyf parsing finds nothing.
    def glyph_height(cp):
        gid = mapping.get(cp, 0)
        if gid == 0 or "glyf" not in tab or "loca" not in tab:
            return 0
        loca_off, _ = tab["loca"]
        loca_fmt = i16(data, head_off + 50)
        if loca_fmt == 0:
            start = u16(data, loca_off + gid * 2) * 2
            end = u16(data, loca_off + (gid + 1) * 2) * 2
        else:
            start = u32(data, loca_off + gid * 4)
            end = u32(data, loca_off + (gid + 1) * 4)
        if end <= start:
            return 0
        glyf_off, _ = tab["glyf"]
        ymin = i16(data, glyf_off + start + 4)
        ymax = i16(data, glyf_off + start + 8)
        return ymax - ymin

    h_height = glyph_height(ord("H"))
    x_glyph_height = glyph_height(ord("x"))
    if h_height > 0:
        cap_height = h_height
    if x_glyph_height > 0:
        x_height = x_glyph_height
    if cap_height == 0:
        cap_height = int(units_per_em * 0.7)
    if x_height == 0:
        x_height = int(units_per_em * 0.5)

    table = []
    for cp in range(0x3000):
        gid = mapping.get(cp, 0)
        table.append(advances[gid] if gid < len(advances) else notdef)

    lines = []
    lines.append("// Generated by gen-font-metrics.py from the host")
    lines.append("// embedded font (DejaVuSans.ttf). Do not edit.")
    lines.append("#ifndef GUEST_FONT_METRICS_H")
    lines.append("#define GUEST_FONT_METRICS_H")
    lines.append("")
    lines.append(f"#define GUEST_FONT_UNITS_PER_EM {units_per_em}")
    lines.append(f"#define GUEST_FONT_ASCENDER {ascender}")
    lines.append(f"#define GUEST_FONT_DESCENDER {descender}")
    lines.append(f"#define GUEST_FONT_LINE_GAP {line_gap}")
    lines.append(f"#define GUEST_FONT_CAP_HEIGHT {cap_height}")
    lines.append(f"#define GUEST_FONT_X_HEIGHT {x_height}")
    lines.append(f"#define GUEST_FONT_NOTDEF_ADVANCE {notdef}")
    lines.append("")
    lines.append("static const unsigned short guest_font_advances[0x3000] = {")
    for row in range(0, 0x3000, 12):
        chunk = ", ".join(str(v) for v in table[row:row + 12])
        lines.append(f"    {chunk},")
    lines.append("};")
    lines.append("")
    lines.append("#endif")
    open(out_path, "w").write("\n".join(lines) + "\n")
    print(f"units_per_em={units_per_em} ascender={ascender} descender={descender} "
          f"line_gap={line_gap} cap={cap_height} x={x_height} notdef={notdef} "
          f"glyphs={num_glyphs} mapped={len(mapping)}")


if __name__ == "__main__":
    main()
