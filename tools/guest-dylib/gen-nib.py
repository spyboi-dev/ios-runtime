#!/usr/bin/env python3
"""Generate NIBArchive .nib files and .storyboardc bundles
for the guest nib/storyboard fixtures.

Format (the runtime parser implements this exactly):

  Header, 42 bytes: magic "NIBArchive" (10 bytes), then
  eight u32 LE fields: minor=1, major=0, objectCount,
  objectOffset, keyCount, keyOffset, valueCount,
  valueOffset.

  Key table at keyOffset: keyCount entries, each an
  unsigned LEB128 varint length + UTF-8 bytes. Class names
  are interned in the same table as value keys.

  Value table at valueOffset: valueCount entries, each a
  varint keyIndex, a u8 type, then the payload:
    0=i8, 1=i16, 2=i32, 3=i64 (LE), 4=true, 5=false,
    6=f32 LE, 7=f64 LE, 8=data (varint length + bytes),
    9=nil, 10=objectref (varint object index).

  Object table at objectOffset: objectCount entries, each
  varint classIndex (into the key table), varint
  firstValueIndex, varint valueCount. An object's values
  are the contiguous value-table range
  [firstValueIndex, firstValueIndex+valueCount).

Object conventions:
  NSString  class "NSString", key "NS.string" (data, UTF-8)
  NSNumber  class "NSNumber", key "NS.number" (numeric)
  NSArray   class "NSArray", repeated "NS.object" objectrefs
  UIColor   class "UIColor", key "NSRGB" data = 4 f32 LE
  UIFont    class "UIFont", keys "UIFontName" (NSString
            ref), "UIFontSize" (double)
  Rect      NSString formatted "{%g, %g}, {%g, %g}"
            (x, y, w, h)
  Views (UIView/UILabel/UIButton/UITextField/UISwitch/
  UISlider/UIImageView): keys "frame" (rect NSString ref),
  "subviews" (NSArray ref), "backgroundColor" (UIColor
  ref), "alpha" double, "hidden" bool, "tag" int,
  "clipsToBounds" bool, "userInteractionEnabled" bool,
  "contentMode" int, "autoresizingMask" int.
  UILabel adds "text", "textColor", "font",
  "textAlignment" int, "numberOfLines" int.
  UIButton adds "normalTitle" NSString, "normalTitleColor"
  UIColor, "buttonType" int.
  UITextField adds "text", "placeholder".
  UISwitch adds "on" bool.
  UISlider adds "value", "minimumValue", "maximumValue"
  doubles.
  UIImageView adds "imageName" NSString (SF symbol name).
  File's Owner: class "IBProxyObject", key
  "IBProxiedObjectIdentifier" NSString "IBFilesOwner".
  Connections: class "IBConnectionRecord" with key
  "connection" (objectref) to an IBOutletConnection
  (keys "label" NSString outlet key, "source" ref holder,
  "destination" ref value) or an IBActionConnection
  ("label" NSString selector, "source" ref control,
  "destination" ref target, "eventMask" int optional,
  default 64 = touchUpInside).
  Top-level objects: objects not referenced by any other
  object's values, excluding IBConnectionRecord,
  IBProxyObject, and the connection objects.

Storyboard: a "<Name>.storyboardc/" directory in the .app
holding scene .nib files plus "Info.plist" (XML plist)
with keys initialScene (string), scenes (array of dicts:
id string, class string, nib string optional, rootScene
string optional for UINavigationController), segues
(array of dicts: from string, identifier string,
destination string, kind string "show"|"present").

Usage:
  gen-nib.py nib-view OUT.nib       NibView.nib fixture
  gen-nib.py list OUT.nib           storyboard List.nib
  gen-nib.py detail OUT.nib         storyboard Detail.nib
  gen-nib.py storyboard OUTDIR      Main.storyboardc bundle
  gen-nib.py --check FILE.nib       parse + round-trip check
  gen-nib.py --check-storyboard DIR storyboard bundle check
"""

import plistlib
import struct
import sys
from pathlib import Path

MAGIC = b"NIBArchive"
MINOR = 1
MAJOR = 0
HEADER_SIZE = 42

T_I8 = 0
T_I16 = 1
T_I32 = 2
T_I64 = 3
T_TRUE = 4
T_FALSE = 5
T_F32 = 6
T_F64 = 7
T_DATA = 8
T_NIL = 9
T_REF = 10

TYPE_NAMES = {
    T_I8: "i8",
    T_I16: "i16",
    T_I32: "i32",
    T_I64: "i64",
    T_TRUE: "true",
    T_FALSE: "false",
    T_F32: "f32",
    T_F64: "f64",
    T_DATA: "data",
    T_NIL: "nil",
    T_REF: "objectref",
}

CONNECTION_CLASSES = {
    "IBConnectionRecord",
    "IBProxyObject",
    "IBOutletConnection",
    "IBActionConnection",
}


# --- Typed values --------------------------------------------


def i8(value):
    return (T_I8, int(value))


def i16(value):
    return (T_I16, int(value))


def i32(value):
    return (T_I32, int(value))


def i64(value):
    return (T_I64, int(value))


def boolean(value):
    return (T_TRUE if value else T_FALSE, bool(value))


def f32(value):
    return (T_F32, float(value))


def f64(value):
    return (T_F64, float(value))


def data(value):
    return (T_DATA, bytes(value))


def nil():
    return (T_NIL, None)


def ref(index):
    return (T_REF, int(index))


# --- Varint + payload codecs ----------------------------------


def encode_varint(value):
    if value < 0:
        raise ValueError(f"varint cannot encode negative value {value}")
    out = bytearray()
    while True:
        byte = value & 0x7F
        value >>= 7
        if value:
            out.append(byte | 0x80)
        else:
            out.append(byte)
            return bytes(out)


def decode_varint(buf, pos):
    result = 0
    shift = 0
    while True:
        if pos >= len(buf):
            raise ValueError("varint overruns buffer")
        byte = buf[pos]
        pos += 1
        result |= (byte & 0x7F) << shift
        if not byte & 0x80:
            return result, pos
        shift += 7
        if shift > 63:
            raise ValueError("varint too long")


def encode_payload(type_code, value):
    if type_code == T_I8:
        return struct.pack("<b", value)
    if type_code == T_I16:
        return struct.pack("<h", value)
    if type_code == T_I32:
        return struct.pack("<i", value)
    if type_code == T_I64:
        return struct.pack("<q", value)
    if type_code in (T_TRUE, T_FALSE, T_NIL):
        return b""
    if type_code == T_F32:
        return struct.pack("<f", value)
    if type_code == T_F64:
        return struct.pack("<d", value)
    if type_code == T_DATA:
        return encode_varint(len(value)) + value
    if type_code == T_REF:
        return encode_varint(value)
    raise ValueError(f"unknown value type {type_code}")


def decode_payload(buf, pos, type_code):
    def take(count):
        nonlocal pos
        if pos + count > len(buf):
            raise ValueError("value payload overruns buffer")
        chunk = buf[pos : pos + count]
        pos += count
        return chunk

    if type_code == T_I8:
        return struct.unpack("<b", take(1))[0], pos
    if type_code == T_I16:
        return struct.unpack("<h", take(2))[0], pos
    if type_code == T_I32:
        return struct.unpack("<i", take(4))[0], pos
    if type_code == T_I64:
        return struct.unpack("<q", take(8))[0], pos
    if type_code == T_TRUE:
        return True, pos
    if type_code == T_FALSE:
        return False, pos
    if type_code == T_F32:
        return struct.unpack("<f", take(4))[0], pos
    if type_code == T_F64:
        return struct.unpack("<d", take(8))[0], pos
    if type_code == T_DATA:
        length, pos = decode_varint(buf, pos)
        return take(length), pos
    if type_code == T_NIL:
        return None, pos
    if type_code == T_REF:
        return decode_varint(buf, pos)
    raise ValueError(f"unknown value type {type_code}")


# --- Serialization ---------------------------------------------


def serialize(keys, objects):
    """objects: [(class_index, [(key_index, type, value), ...]), ...]"""
    key_table = bytearray()
    for key in keys:
        encoded = key.encode("utf-8")
        key_table += encode_varint(len(encoded))
        key_table += encoded

    value_table = bytearray()
    first_indices = []
    value_count = 0
    for _class_index, values in objects:
        first_indices.append(value_count)
        for key_index, type_code, value in values:
            value_table += encode_varint(key_index)
            value_table += bytes([type_code])
            value_table += encode_payload(type_code, value)
            value_count += 1

    object_table = bytearray()
    for (class_index, values), first in zip(objects, first_indices):
        object_table += encode_varint(class_index)
        object_table += encode_varint(first)
        object_table += encode_varint(len(values))

    key_offset = HEADER_SIZE
    value_offset = key_offset + len(key_table)
    object_offset = value_offset + len(value_table)
    header = MAGIC + struct.pack(
        "<8I",
        MINOR,
        MAJOR,
        len(objects),
        object_offset,
        len(keys),
        key_offset,
        value_count,
        value_offset,
    )
    assert len(header) == HEADER_SIZE
    return header + bytes(key_table) + bytes(value_table) + bytes(object_table)


class NibBuilder:
    def __init__(self):
        self.keys = []
        self._key_index = {}
        # [(class_name, [(key, (type, value)), ...]), ...]
        self.objects = []

    def key_index(self, key):
        if key not in self._key_index:
            self._key_index[key] = len(self.keys)
            self.keys.append(key)
        return self._key_index[key]

    def add_object(self, class_name, values):
        self.key_index(class_name)
        for key, _typed in values:
            self.key_index(key)
        self.objects.append((class_name, list(values)))
        return len(self.objects) - 1

    # -- Value-object helpers (each returns an object index) --

    def string(self, text):
        return self.add_object("NSString", [("NS.string", data(text.encode("utf-8")))])

    def number(self, value):
        if isinstance(value, float):
            typed = f64(value)
        else:
            typed = i64(value)
        return self.add_object("NSNumber", [("NS.number", typed)])

    def rect(self, x, y, width, height):
        return self.string("{%g, %g}, {%g, %g}" % (x, y, width, height))

    def color(self, r, g, b, a):
        return self.add_object(
            "UIColor", [("NSRGB", data(struct.pack("<4f", r, g, b, a)))]
        )

    def font(self, name, size):
        return self.add_object(
            "UIFont",
            [
                ("UIFontName", ref(self.string(name))),
                ("UIFontSize", f64(size)),
            ],
        )

    def array(self, indices):
        return self.add_object(
            "NSArray", [("NS.object", ref(index)) for index in indices]
        )

    def owner(self):
        return self.add_object(
            "IBProxyObject",
            [("IBProxiedObjectIdentifier", ref(self.string("IBFilesOwner")))],
        )

    def outlet(self, label, source, destination):
        connection = self.add_object(
            "IBOutletConnection",
            [
                ("label", ref(self.string(label))),
                ("source", ref(source)),
                ("destination", ref(destination)),
            ],
        )
        return self.add_object(
            "IBConnectionRecord", [("connection", ref(connection))]
        )

    def action(self, selector, source, destination, event_mask=64):
        connection = self.add_object(
            "IBActionConnection",
            [
                ("label", ref(self.string(selector))),
                ("source", ref(source)),
                ("destination", ref(destination)),
                ("eventMask", i32(event_mask)),
            ],
        )
        return self.add_object(
            "IBConnectionRecord", [("connection", ref(connection))]
        )

    # -- View helpers --

    def view(
        self,
        class_name,
        frame,
        subviews=None,
        background=None,
        extra=(),
        user_interaction=True,
        tag=0,
    ):
        values = [("frame", ref(self.rect(*frame)))]
        if background is not None:
            values.append(("backgroundColor", ref(self.color(*background))))
        values += [
            ("alpha", f64(1.0)),
            ("hidden", boolean(False)),
            ("tag", i32(tag)),
            ("clipsToBounds", boolean(False)),
            ("userInteractionEnabled", boolean(user_interaction)),
            ("contentMode", i32(0)),
            ("autoresizingMask", i32(0)),
        ]
        if subviews is not None:
            values.append(("subviews", ref(self.array(subviews))))
        values += list(extra)
        return self.add_object(class_name, values)

    def label(self, frame, text, size=20, color=(0.0, 0.0, 0.0, 1.0)):
        extra = [
            ("text", ref(self.string(text))),
            ("textColor", ref(self.color(*color))),
            ("font", ref(self.font(".SFUI-Regular", size))),
            ("textAlignment", i32(0)),
            ("numberOfLines", i32(1)),
        ]
        return self.view(
            "UILabel", frame, extra=extra, user_interaction=False
        )

    def button(self, frame, title):
        extra = [
            ("normalTitle", ref(self.string(title))),
            ("normalTitleColor", ref(self.color(1.0, 1.0, 1.0, 1.0))),
            ("buttonType", i32(1)),
        ]
        return self.view(
            "UIButton",
            frame,
            background=(0.0, 122.0 / 255.0, 1.0, 1.0),
            extra=extra,
        )

    def build(self):
        objects = []
        for class_name, values in self.objects:
            encoded_values = [
                (self.key_index(key), type_code, value)
                for key, (type_code, value) in values
            ]
            objects.append((self.key_index(class_name), encoded_values))
        return serialize(self.keys, objects)


# --- Fixtures ---------------------------------------------------

WHITE = (1.0, 1.0, 1.0, 1.0)
FULL_FRAME = (0, 0, 390, 844)


def build_nib_view():
    """NibView.nib: root view, 'From Nib' label, 'Tap Me' button.

    Connections: outlet label (owner -> label), action
    tapAction: (button -> owner).
    """
    builder = NibBuilder()
    owner = builder.owner()
    label = builder.label((20, 100, 350, 40), "From Nib", size=20)
    button = builder.button((20, 160, 350, 50), "Tap Me")
    builder.view("UIView", FULL_FRAME, subviews=[label, button], background=WHITE)
    builder.outlet("label", owner, label)
    builder.action("tapAction:", button, owner)
    return builder.build()


def build_list_nib():
    """List.nib: 'Scene One' label, 'Next' button -> nextAction:."""
    builder = NibBuilder()
    owner = builder.owner()
    label = builder.label((20, 100, 350, 40), "Scene One", size=20)
    button = builder.button((20, 160, 350, 50), "Next")
    builder.view("UIView", FULL_FRAME, subviews=[label, button], background=WHITE)
    builder.action("nextAction:", button, owner)
    return builder.build()


def build_detail_nib():
    """Detail.nib: 'Scene Two' label."""
    builder = NibBuilder()
    builder.owner()
    label = builder.label((20, 100, 350, 40), "Scene Two", size=20)
    builder.view("UIView", FULL_FRAME, subviews=[label], background=WHITE)
    return builder.build()


STORYBOARD_INFO = {
    "initialScene": "nav",
    "scenes": [
        {"id": "nav", "class": "UINavigationController", "rootScene": "list"},
        {"id": "list", "class": "ListViewController", "nib": "List"},
        {"id": "detail", "class": "DetailViewController", "nib": "Detail"},
    ],
    "segues": [
        {
            "from": "list",
            "identifier": "showDetail",
            "destination": "detail",
            "kind": "show",
        }
    ],
}


def build_storyboard(outdir):
    outdir = Path(outdir)
    outdir.mkdir(parents=True, exist_ok=True)
    (outdir / "List.nib").write_bytes(build_list_nib())
    (outdir / "Detail.nib").write_bytes(build_detail_nib())
    with open(outdir / "Info.plist", "wb") as handle:
        plistlib.dump(STORYBOARD_INFO, handle, fmt=plistlib.FMT_XML)
    return outdir


# --- Reader / checker -------------------------------------------


class NibError(ValueError):
    pass


class ParsedNib:
    def __init__(self, raw):
        self.raw = raw
        if len(raw) < HEADER_SIZE:
            raise NibError(f"file shorter than {HEADER_SIZE}-byte header")
        if raw[: len(MAGIC)] != MAGIC:
            raise NibError(f"bad magic {raw[: len(MAGIC)]!r}")
        (
            self.minor,
            self.major,
            self.object_count,
            self.object_offset,
            self.key_count,
            self.key_offset,
            self.value_count,
            self.value_offset,
        ) = struct.unpack("<8I", raw[len(MAGIC) : HEADER_SIZE])
        if self.minor != MINOR or self.major != MAJOR:
            raise NibError(f"unsupported version minor={self.minor} major={self.major}")
        for name, offset in (
            ("keyOffset", self.key_offset),
            ("valueOffset", self.value_offset),
            ("objectOffset", self.object_offset),
        ):
            if offset < HEADER_SIZE or offset > len(raw):
                raise NibError(f"{name} {offset} outside file of {len(raw)} bytes")

        self.keys = []
        pos = self.key_offset
        for _ in range(self.key_count):
            length, pos = decode_varint(raw, pos)
            if pos + length > len(raw):
                raise NibError("key bytes overrun file")
            self.keys.append(raw[pos : pos + length].decode("utf-8"))
            pos += length

        self.values = []  # [(key_index, type, value), ...]
        pos = self.value_offset
        for _ in range(self.value_count):
            key_index, pos = decode_varint(raw, pos)
            if key_index >= self.key_count:
                raise NibError(f"value key index {key_index} out of range")
            if pos >= len(raw):
                raise NibError("value type overruns file")
            type_code = raw[pos]
            pos += 1
            value, pos = decode_payload(raw, pos, type_code)
            if type_code == T_REF and value >= self.object_count:
                raise NibError(f"objectref {value} out of range")
            self.values.append((key_index, type_code, value))

        self.objects = []  # [(class_index, first_value, value_count), ...]
        pos = self.object_offset
        for _ in range(self.object_count):
            class_index, pos = decode_varint(raw, pos)
            first, pos = decode_varint(raw, pos)
            count, pos = decode_varint(raw, pos)
            if class_index >= self.key_count:
                raise NibError(f"object class index {class_index} out of range")
            if first + count > self.value_count:
                raise NibError(
                    f"object value range [{first}, {first + count}) "
                    f"outside value table of {self.value_count}"
                )
            self.objects.append((class_index, first, count))

    def class_name(self, index):
        return self.keys[self.objects[index][0]]

    def object_values(self, index):
        _class_index, first, count = self.objects[index]
        return [
            (self.keys[key_index], type_code, value)
            for key_index, type_code, value in self.values[first : first + count]
        ]

    def get(self, index, key):
        for value_key, type_code, value in self.object_values(index):
            if value_key == key:
                return type_code, value
        return None

    def as_string(self, index):
        if self.class_name(index) != "NSString":
            return None
        found = self.get(index, "NS.string")
        if found is None or found[0] != T_DATA:
            return None
        return found[1].decode("utf-8")

    def top_level(self):
        referenced = set()
        for _key_index, type_code, value in self.values:
            if type_code == T_REF:
                referenced.add(value)
        return [
            index
            for index in range(self.object_count)
            if index not in referenced
            and self.class_name(index) not in CONNECTION_CLASSES
        ]

    def reencode(self):
        objects = []
        for class_index, first, count in self.objects:
            objects.append((class_index, self.values[first : first + count]))
        return serialize(self.keys, objects)

    def describe_value(self, type_code, value):
        if type_code == T_REF:
            text = self.as_string(value)
            suffix = f' "{text}"' if text is not None else ""
            return f"@{value}({self.class_name(value)}){suffix}"
        if type_code == T_DATA:
            return f"data[{len(value)}] {value.hex()}"
        if type_code in (T_TRUE, T_FALSE):
            return "true" if value else "false"
        if type_code == T_NIL:
            return "nil"
        return repr(value)

    def dump(self):
        lines = [
            f"version minor={self.minor} major={self.major} "
            f"objects={self.object_count} keys={self.key_count} "
            f"values={self.value_count}"
        ]
        for index in range(self.object_count):
            lines.append(f"  [{index}] {self.class_name(index)}")
            for key, type_code, value in self.object_values(index):
                lines.append(
                    f"      {key} ({TYPE_NAMES[type_code]}) = "
                    f"{self.describe_value(type_code, value)}"
                )
        top = ", ".join(
            f"@{index}({self.class_name(index)})" for index in self.top_level()
        )
        lines.append(f"  top-level: {top}")
        return "\n".join(lines)


def check_nib(path, verbose=True):
    raw = Path(path).read_bytes()
    parsed = ParsedNib(raw)
    if not parsed.top_level():
        raise NibError("no top-level objects")
    reencoded = parsed.reencode()
    if reencoded != raw:
        diff = next(
            (i for i, (a, b) in enumerate(zip(reencoded, raw)) if a != b),
            min(len(reencoded), len(raw)),
        )
        raise NibError(
            f"round-trip mismatch at byte {diff} "
            f"(re-encoded {len(reencoded)} bytes, file {len(raw)} bytes)"
        )
    if verbose:
        print(f"check {path}: {len(raw)} bytes")
        print(parsed.dump())
        print(f"  round-trip OK ({len(raw)} bytes)")
    return parsed


def check_storyboard(directory):
    directory = Path(directory)
    info_path = directory / "Info.plist"
    if not info_path.is_file():
        raise NibError(f"missing {info_path}")
    with open(info_path, "rb") as handle:
        info = plistlib.load(handle)
    scenes = info.get("scenes", [])
    scene_ids = [scene.get("id") for scene in scenes]
    initial = info.get("initialScene")
    if initial not in scene_ids:
        raise NibError(f"initialScene {initial!r} not in scenes {scene_ids}")
    for scene in scenes:
        if not scene.get("class"):
            raise NibError(f"scene {scene.get('id')!r} has no class")
        root_scene = scene.get("rootScene")
        if root_scene is not None and root_scene not in scene_ids:
            raise NibError(f"scene {scene.get('id')!r} rootScene {root_scene!r} unknown")
        nib_name = scene.get("nib")
        if nib_name is not None:
            nib_path = directory / f"{nib_name}.nib"
            if not nib_path.is_file():
                raise NibError(f"scene {scene.get('id')!r} nib {nib_path} missing")
            check_nib(nib_path)
    for segue in info.get("segues", []):
        if segue.get("from") not in scene_ids:
            raise NibError(f"segue from {segue.get('from')!r} unknown")
        if segue.get("destination") not in scene_ids:
            raise NibError(f"segue destination {segue.get('destination')!r} unknown")
        if segue.get("kind") not in ("show", "present"):
            raise NibError(f"segue kind {segue.get('kind')!r} not show|present")
    print(
        f"storyboard OK: {directory} initialScene={initial} "
        f"scenes={scene_ids} segues={len(info.get('segues', []))}"
    )


# --- CLI ---------------------------------------------------------


def main(argv):
    if len(argv) < 3:
        print(__doc__)
        return 2
    command, target = argv[1], argv[2]
    try:
        if command == "nib-view":
            Path(target).write_bytes(build_nib_view())
            print(f"wrote {target}")
        elif command == "list":
            Path(target).write_bytes(build_list_nib())
            print(f"wrote {target}")
        elif command == "detail":
            Path(target).write_bytes(build_detail_nib())
            print(f"wrote {target}")
        elif command == "storyboard":
            build_storyboard(target)
            print(f"wrote storyboard bundle {target}")
        elif command == "--check":
            check_nib(target)
        elif command == "--check-storyboard":
            check_storyboard(target)
        else:
            print(f"unknown command {command!r}")
            print(__doc__)
            return 2
    except (NibError, ValueError, OSError) as error:
        print(f"gen-nib: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
