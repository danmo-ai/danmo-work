#!/usr/bin/env python3
"""Ingest, normalize, split and verify frame-accurate white-model previz exports.

Subcommands:
  ingest     loose storyboard (text / csv / markdown table / partial json) -> contract
  normalize  contract -> frame-accurate manifest
  split      master.mp4 -> per-shot clips + rebuilt master
  verify     check exported clips (and master) against the manifest
"""
import argparse
import csv
import json
import math
import re
import shutil
import subprocess
import sys
from fractions import Fraction
from pathlib import Path

SCHEMA_VERSION = "1.0"

SHOT_SIZES = ("wide", "full", "medium", "close", "insert")

DEFAULT_TABLE = {
    "fps": 24,
    "width": 1280,
    "height": 720,
    "base_duration_sec": 3.0,
    "min_frames": 24,
    "shot_size_seconds": {
        "wide": 3.6,
        "full": 3.6,
        "medium": 3.0,
        "close": 2.1,
        "insert": 2.1,
    },
    "shot_size_lens": {
        "wide": 18,
        "full": 24,
        "medium": 40,
        "close": 50,
        "insert": 50,
    },
    "camera_height_m": 1.5,
}

SHOT_SIZE_PATTERNS = (
    (r"(?:插入|空镜|道具特写|insert|cutaway)", "insert"),
    (r"(?:大特写|特写|close[\s-]?up|closeup|\bclose\b|面部|近景)", "close"),
    (r"(?:中景|半身|medium)", "medium"),
    (r"(?:全景|全身|\bfull\b)", "full"),
    (r"(?:大远景|极远景|远景|\bwide\b|long shot)", "wide"),
)

LENS_PATTERNS = (
    (r"(?:广角|wide[\s-]?angle)", 18),
    (r"(?:长焦|望远|telephoto)", 85),
)

HEIGHT_PATTERNS = (
    (r"(?:低角度|仰拍|低机位|仰角)", 0.9),
    (r"(?:俯拍|高角度|顶拍|航拍|鸟瞰)", 3.0),
    (r"(?:平视|眼高)", 1.6),
)

TRANSITION_PATTERNS = (
    (r"(?:叠化|dissolve)", "dissolve"),
    (r"(?:切动作|动接动|cut[\s-]?on[\s-]?action)", "cut_on_action"),
    (r"(?:闪白|白闪|flash)", "hard_cut"),
    (r"(?:淡入|fade[\s-]?in)", "open"),
)

MOVE_KEYWORDS = (
    "推镜", "推近", "推进", "拉远", "拉开", "摇镜", "横摇", "摇移", "跟拍",
    "手持", "升降", "俯拍", "仰拍", "低角度", "顶拍", "环绕", "甩镜", "变焦",
)

HEADER_ALIASES = {
    "source_label": ("镜号", "镜头号", "镜头", "分镜号", "编号", "shot", "shotno",
                     "shot_no", "no", "id", "镜"),
    "scene": ("场次", "场", "scene", "sc"),
    "shot_size": ("景别", "景", "size", "shot_size", "shotsize", "shot size"),
    "action": ("画面内容", "画面", "内容", "动作", "描述", "说明", "内容描述",
               "action", "description", "visual"),
    "dialogue": ("台词", "对白", "旁白", "字幕", "dialogue", "line"),
    "duration": ("时长", "秒", "秒数", "duration", "dur", "length", "time", "seconds"),
    "camera_move": ("机位", "运镜", "镜头运动", "摄影", "camera", "camera_move",
                    "movement", "move"),
    "cast": ("角色", "人物", "演员", "cast", "character", "characters"),
    "props": ("道具", "props", "prop", "物件"),
    "transition": ("转场", "transition", "剪辑"),
}


def fail(message):
    raise ValueError(message)


def load_json(path):
    with Path(path).open(encoding="utf-8") as handle:
        return json.load(handle)


def save_json(path, data):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    temp = path.with_suffix(path.suffix + ".tmp")
    temp.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    temp.replace(path)


def timecode(seconds):
    millis = int(round(seconds * 1000))
    hours, rem = divmod(millis, 3600000)
    minutes, rem = divmod(rem, 60000)
    secs, ms = divmod(rem, 1000)
    return f"{hours:02d}:{minutes:02d}:{secs:02d}.{ms:03d}"


# --------------------------------------------------------------------------
# ingest: loose input -> contract
# --------------------------------------------------------------------------

class Ctx:
    """Carries strict mode plus every inference we made."""

    def __init__(self, strict, defaults):
        self.strict = strict
        self.defaults = defaults
        self.assumptions = []
        self.errors = []

    def infer(self, shot, shot_id, field, value, reason):
        if shot is not None:
            shot.setdefault("inferred", {})[field] = reason
        self.assumptions.append({
            "shot_id": shot_id,
            "field": field,
            "value": value,
            "reason": reason,
        })
        if self.strict:
            self.errors.append(f"{shot_id}: {field} would be inferred ({reason}); --strict forbids it")

    def raise_if_errors(self):
        if self.errors:
            fail("strict mode rejected inferred fields:\n  - " + "\n  - ".join(self.errors))


def load_defaults(path):
    table = json.loads(json.dumps(DEFAULT_TABLE))
    if not path:
        return table
    override = load_json(path)
    if not isinstance(override, dict):
        fail("--defaults must be a JSON object")
    for key, value in override.items():
        if isinstance(value, dict) and isinstance(table.get(key), dict):
            table[key].update(value)
        else:
            table[key] = value
    return table


def sniff_format(text):
    stripped = text.lstrip("\ufeff \t\r\n")
    if stripped.startswith("{") or stripped.startswith("["):
        return "json"
    lines = [line.strip() for line in text.splitlines() if line.strip()]
    for i, line in enumerate(lines):
        if line.startswith("|") and i + 1 < len(lines) and re.match(
                r"^\|[\s:|-]+\|?\s*$", lines[i + 1]):
            return "mdtable"
    if lines:
        first = lines[0]
        for delim in (",", "\t", ";"):
            if first.count(delim) >= 2:
                return "csv"
    return "text"


def parse_json_input(text):
    data = json.loads(text)
    if isinstance(data, list):
        return {"shots": data}
    if not isinstance(data, dict):
        fail("JSON input must be an object or an array of shots")
    if "shots" not in data:
        fail("JSON input has no shots[]")
    return data


def parse_md_table(text):
    rows = []
    for line in text.splitlines():
        s = line.strip()
        if not s.startswith("|"):
            continue
        cells = [c.strip() for c in s.strip("|").split("|")]
        if not cells:
            continue
        if all(not c or re.fullmatch(r":?-{2,}:?", c.replace(" ", "")) for c in cells):
            continue
        rows.append(cells)
    if len(rows) < 2:
        fail("markdown table needs a header row and at least one data row")
    header = rows[0]
    return [dict(zip(header, r + [""] * (len(header) - len(r)))) for r in rows[1:]]


def parse_csv(text):
    sample = text[:8192]
    delim = ","
    try:
        delim = csv.Sniffer().sniff(sample, delimiters=",\t;").delimiter
    except csv.Error:
        lines = [line for line in text.splitlines() if line.strip()]
        first = lines[0] if lines else ""
        counts = {d: first.count(d) for d in (",", "\t", ";")}
        best = max(counts, key=counts.get)
        delim = best if counts[best] > 0 else ","
    reader = csv.reader(text.splitlines(), delimiter=delim)
    rows = [[c.strip() for c in row] for row in reader if any(c.strip() for c in row)]
    if len(rows) < 2:
        fail("CSV needs a header row and at least one data row")
    header = rows[0]
    return [dict(zip(header, r + [""] * (len(header) - len(r)))) for r in rows[1:]]


SHOT_LINE_RE = re.compile(
    r"^(?:[-*•]\s*)?(?:镜头|分镜|shot|镜)\s*[#:：]?\s*([0-9]{1,3}[A-Za-z]?)"
    r"\s*[.、:：)）\-]?\s*(.*)$",
    re.IGNORECASE,
)
NUM_LINE_RE = re.compile(r"^(\d{1,3}[A-Za-z]?)\s*[.、)）]\s*(.+)$")
CONNECTOR_RE = re.compile(r"^(?:首先|先|然后|接着|随后|之后|再|最后|终于)\s*[，,]?\s*")


def split_narrative(text):
    parts = re.split(r"[。；;！!？?]\s*", text)
    parts = [CONNECTOR_RE.sub("", p).strip() for p in parts if p.strip()]
    if len(parts) <= 1:
        parts = re.split(r"[，,]\s*(?=然后|接着|随后|最后|再)", text)
        parts = [CONNECTOR_RE.sub("", p).strip() for p in parts if p.strip()]
    return parts


def parse_text_input(text):
    shots = []
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        match = SHOT_LINE_RE.match(line)
        if match:
            shots.append({"source_label": match.group(1), "text": match.group(2).strip()})
            continue
        match = NUM_LINE_RE.match(line)
        if match:
            shots.append({"source_label": match.group(1), "text": match.group(2).strip()})
            continue
        if shots:
            shots[-1]["text"] = (shots[-1]["text"] + " " + line).strip()
        else:
            shots.append({"source_label": "", "text": line})
    if len(shots) == 1:
        segments = split_narrative(shots[0]["text"])
        if len(segments) > 1:
            shots = [{"source_label": "", "text": seg} for seg in segments]
    if not shots:
        fail("no shots found in text input")
    return shots


def detect_shot_size(text):
    if not text:
        return None
    lower = text.lower()
    for pattern, size in SHOT_SIZE_PATTERNS:
        if re.search(pattern, lower):
            return size
    return None


def normalize_shot_size(value):
    if not value:
        return None
    lower = str(value).strip().lower()
    for pattern, size in SHOT_SIZE_PATTERNS:
        if re.search(pattern, lower):
            return size
    if lower in SHOT_SIZES:
        return lower
    return None


def extract_duration_sec(text):
    if not text:
        return None
    match = re.search(r"(\d{1,2}):(\d{2})", text)
    if match:
        return int(match.group(1)) * 60 + int(match.group(2))
    match = re.search(r"(\d+(?:\.\d+)?)\s*(?:秒|s\b|sec\b|secs\b|seconds?\b)", text, re.IGNORECASE)
    if match:
        return float(match.group(1))
    return None


def strip_duration_phrase(text):
    text = re.sub(r"(\d{1,2}):(\d{2})", " ", text)
    text = re.sub(r"\d+(?:\.\d+)?\s*(?:秒|s\b|sec\b|secs\b|seconds?\b)", " ", text, flags=re.IGNORECASE)
    return re.sub(r"\s+", " ", text).strip(" ，,;；")


NULL_TOKENS = {"无", "—", "-", "–", "none", "n/a", "na", "null", "没有", "暂无", "/"}


def is_null_value(value):
    return str(value).strip().lower() in NULL_TOKENS


def clean_list(values):
    out = []
    for value in values:
        text = str(value).strip()
        if not text or is_null_value(text):
            continue
        out.append(text)
    return out


def extract_dialogue(text):
    match = re.search(r"(?:台词|对白|旁白|字幕)\s*[:：]\s*(.+)", text)
    if match:
        value = match.group(1).strip()
        quoted = re.match(r"[「“\"]([^」”\"]+)[」”\"]", value)
        if quoted:
            return quoted.group(1).strip()
        value = strip_duration_phrase(value)
        return None if not value or is_null_value(value) else value
    quoted = re.findall(r"[「“\"]([^」”\"]+)[」”\"]", text)
    return " ".join(quoted).strip() if quoted else None


def extract_named_list(text, labels):
    for label in labels:
        match = re.search(label + r"\s*[:：]\s*([^\n]+)", text)
        if match:
            return clean_list(re.split(r"[、,，/\s]+", match.group(1)))
    return None


def extract_fields_from_text(text, defaults):
    result = {"raw_text": text}
    size = detect_shot_size(text)
    if size:
        result["shot_size"] = size
    duration = extract_duration_sec(text)
    if duration:
        result["duration_sec"] = duration
    dialogue = extract_dialogue(text)
    if dialogue:
        result["dialogue"] = dialogue
    cast = extract_named_list(text, ("角色", "人物", "演员"))
    if cast:
        result["cast"] = cast
    props = extract_named_list(text, ("道具", "物件"))
    if props:
        result["props"] = props

    move = [kw for kw in MOVE_KEYWORDS if kw in text]
    camera = {}
    if move:
        camera["move"] = "，".join(move)
    for pattern, lens in LENS_PATTERNS:
        if re.search(pattern, text, re.IGNORECASE):
            camera["lens_mm"] = lens
            break
    for pattern, height in HEIGHT_PATTERNS:
        if re.search(pattern, text):
            camera["height_m"] = height
            break
    if camera:
        result["camera"] = camera

    for pattern, transition in TRANSITION_PATTERNS:
        if re.search(pattern, text, re.IGNORECASE):
            result["transition_in"] = transition
            break

    action = text
    if dialogue:
        action = action.replace(dialogue, " ")
    action = strip_duration_phrase(action)
    action = re.sub(r"(?:台词|对白|旁白|字幕|角色|人物|演员|道具|物件)\s*[:：][^\n]*", " ", action)
    result["action"] = re.sub(r"\s+", " ", action).strip(" ，,;；")
    return result


def header_key(name):
    cleaned = re.sub(r"[\s:：]+", "", str(name)).lower()
    for field, aliases in HEADER_ALIASES.items():
        for alias in aliases:
            if cleaned == re.sub(r"[\s:：]+", "", alias).lower():
                return field
    return None


def table_rows_to_raw(rows):
    shots = []
    unmapped = []
    for row in rows:
        mapped = {}
        extras = []
        for header, value in row.items():
            if not str(value).strip():
                continue
            key = header_key(header)
            if key:
                mapped[key] = str(value).strip()
            else:
                extras.append(str(value).strip())
        raw = {}
        if mapped.get("source_label"):
            raw["source_label"] = mapped["source_label"]
        if mapped.get("scene"):
            raw["scene"] = mapped["scene"]
        if mapped.get("shot_size"):
            raw["shot_size"] = mapped["shot_size"]
        if mapped.get("dialogue") and not is_null_value(mapped["dialogue"]):
            raw["dialogue"] = mapped["dialogue"].strip("「」“”\"'")
        if mapped.get("duration"):
            seconds = extract_duration_sec(mapped["duration"])
            if seconds:
                raw["duration_sec"] = seconds
            elif re.fullmatch(r"\d+(?:\.\d+)?", mapped["duration"]):
                raw["duration_sec"] = float(mapped["duration"])
        camera = {}
        if mapped.get("camera_move"):
            camera["move"] = mapped["camera_move"]
        if camera:
            raw["camera"] = camera
        cast = clean_list(re.split(r"[、,，/\s]+", mapped["cast"])) if mapped.get("cast") else []
        if cast:
            raw["cast"] = cast
        props = clean_list(re.split(r"[、,，/\s]+", mapped["props"])) if mapped.get("props") else []
        if props:
            raw["props"] = props
        if mapped.get("transition"):
            for pattern, transition in TRANSITION_PATTERNS:
                if re.search(pattern, mapped["transition"], re.IGNORECASE):
                    raw["transition_in"] = transition
                    break
        action = mapped.get("action") or "，".join(extras)
        if action:
            raw["action"] = action
            size = normalize_shot_size(raw.get("shot_size")) or detect_shot_size(action)
            if size:
                raw.setdefault("shot_size", size)
            camera_lens = next(
                (lens for pattern, lens in LENS_PATTERNS if re.search(pattern, action, re.IGNORECASE)),
                None,
            )
            if camera_lens:
                raw.setdefault("camera", {})["lens_mm"] = camera_lens
            camera_height = next(
                (height for pattern, height in HEIGHT_PATTERNS if re.search(pattern, action)),
                None,
            )
            if camera_height:
                raw.setdefault("camera", {})["height_m"] = camera_height
            if "transition_in" not in raw:
                for pattern, transition in TRANSITION_PATTERNS:
                    if re.search(pattern, action, re.IGNORECASE):
                        raw["transition_in"] = transition
                        break
        shots.append(raw)
    if not shots:
        fail("no data rows in table")
    return shots


def parse_input(path, fmt):
    text = Path(path).read_text(encoding="utf-8")
    if fmt in (None, "auto"):
        fmt = sniff_format(text)
    if fmt == "json":
        return parse_json_input(text), "json"
    if fmt == "mdtable":
        return {"shots": table_rows_to_raw(parse_md_table(text))}, "mdtable"
    if fmt == "csv":
        return {"shots": table_rows_to_raw(parse_csv(text))}, "csv"
    if fmt != "text":
        fail(f"unsupported --format {fmt!r}")
    defaults = DEFAULT_TABLE
    shots = []
    for entry in parse_text_input(text):
        raw = extract_fields_from_text(entry["text"], defaults)
        raw["source_label"] = entry.get("source_label", "")
        raw.pop("raw_text", None)
        shots.append(raw)
    return {"shots": shots}, "text"


def distribute_frames(total_frames, weights, min_frames):
    total_weight = sum(weights)
    if total_weight <= 0:
        fail("cannot distribute duration: total weight is zero")
    exact = [total_frames * w / total_weight for w in weights]
    floors = [int(math.floor(value)) for value in exact]
    remainder = total_frames - sum(floors)
    order = sorted(range(len(exact)), key=lambda i: exact[i] - floors[i], reverse=True)
    i = 0
    while remainder > 0:
        floors[order[i % len(order)]] += 1
        remainder -= 1
        i += 1
    for index, frames in enumerate(floors):
        if frames < min_frames:
            fail(
                f"shot {index + 1} would get {frames} frames (< min_frames {min_frames}); "
                "increase --total-sec or lower min_frames"
            )
    return floors


def lookup_path(data, dotted):
    value = data
    for part in dotted.split("."):
        if not isinstance(value, dict) or part not in value:
            return None
        value = value[part]
    return value


def build_contract(raw_doc, fmt, total_sec, strict, defaults):
    ctx = Ctx(strict, defaults)
    global_id = "*"

    fps = raw_doc.get("fps")
    if not isinstance(fps, int) or isinstance(fps, bool) or fps <= 0:
        fps = defaults["fps"]
        ctx.infer(None, global_id, "fps", fps, "default:fps")

    width = raw_doc.get("width")
    if not isinstance(width, int) or isinstance(width, bool) or width <= 0:
        width = defaults["width"]
        ctx.infer(None, global_id, "width", width, "default:width")
    height = raw_doc.get("height")
    if not isinstance(height, int) or isinstance(height, bool) or height <= 0:
        height = defaults["height"]
        ctx.infer(None, global_id, "height", height, "default:height")

    raw_shots = raw_doc.get("shots")
    if not isinstance(raw_shots, list) or not raw_shots:
        fail("no shots to ingest")

    shots = []
    used_ids = set()
    explicit_frames = []

    for ordinal, raw in enumerate(raw_shots, 1):
        if not isinstance(raw, dict):
            fail(f"shot {ordinal} is not an object")
        shot = dict(raw)

        source_label = raw.get("source_label") or raw.get("source") or ""
        if isinstance(source_label, (int, float)):
            source_label = str(source_label)

        raw_id = str(raw.get("id", "")).strip()
        if raw_id and re.fullmatch(r"[A-Za-z0-9_.-]+", raw_id):
            shot_id = raw_id
            if shot_id in used_ids:
                suffix = 2
                while f"{shot_id}-{suffix}" in used_ids:
                    suffix += 1
                new_id = f"{shot_id}-{suffix}"
                ctx.infer(shot, shot_id, "id", new_id, "duplicate:id")
                shot_id = new_id
        else:
            shot_id = f"S{ordinal:03d}"
            ctx.infer(shot, shot_id, "id", shot_id, "default:ordinal")
        used_ids.add(shot_id)
        shot["id"] = shot_id
        if source_label:
            shot["source_label"] = source_label

        size = normalize_shot_size(raw.get("shot_size"))
        if size is None:
            size = detect_shot_size(raw.get("action") or "") or "medium"
            ctx.infer(shot, shot_id, "shot_size", size, "detect-or-default:shot_size")
        shot["shot_size"] = size

        action = raw.get("action")
        if not isinstance(action, str) or not action.strip():
            action = "未声明动作"
            ctx.infer(shot, shot_id, "action", action, "missing:action")
        shot["action"] = action.strip()

        camera = raw.get("camera") if isinstance(raw.get("camera"), dict) else {}
        camera = dict(camera)
        if not isinstance(camera.get("lens_mm"), (int, float)):
            lens = defaults["shot_size_lens"].get(size, 40)
            camera["lens_mm"] = lens
            ctx.infer(shot, shot_id, "camera.lens_mm", lens, f"default:shot_size={size}")
        if not isinstance(camera.get("height_m"), (int, float)):
            height_m = defaults["camera_height_m"]
            camera["height_m"] = height_m
            ctx.infer(shot, shot_id, "camera.height_m", height_m, "default:camera_height")
        shot["camera"] = camera

        cast = raw.get("cast") or []
        if isinstance(cast, str):
            cast = re.split(r"[、,，/\s]+", cast)
        shot["cast"] = clean_list(cast)
        props = raw.get("props") or []
        if isinstance(props, str):
            props = re.split(r"[、,，/\s]+", props)
        shot["props"] = clean_list(props)

        axis = raw.get("axis")
        if not isinstance(axis, dict):
            side = "on_axis" if len(cast) <= 1 else "A"
            axis = {"side": side}
            ctx.infer(shot, shot_id, "axis.side", side, "default:cast-count")
        elif axis.get("side") not in ("A", "B", "on_axis"):
            axis = dict(axis)
            axis["side"] = "A" if len(cast) > 1 else "on_axis"
            ctx.infer(shot, shot_id, "axis.side", axis["side"], "invalid:axis.side")
        shot["axis"] = axis

        transition = raw.get("transition_in")
        if transition not in ("open", "hard_cut", "cut_on_action", "dissolve", "insert"):
            transition = "open" if ordinal == 1 else "hard_cut"
            shot["transition_in"] = transition
            ctx.infer(shot, shot_id, "transition_in", transition, "default:cut-pattern")
        else:
            shot["transition_in"] = transition

        group_policy = raw.get("group_policy")
        if group_policy not in ("single_group", "mergeable", "critical_insert"):
            group_policy = "critical_insert" if size == "insert" else "single_group"
            shot["group_policy"] = group_policy
            ctx.infer(shot, shot_id, "group_policy", group_policy, f"default:shot_size={size}")
        else:
            shot["group_policy"] = group_policy

        frames = None
        if isinstance(raw.get("duration_frames"), int) and not isinstance(raw.get("duration_frames"), bool) \
                and raw["duration_frames"] > 0:
            frames = raw["duration_frames"]
        elif isinstance(raw.get("duration_sec"), (int, float)) and not isinstance(raw.get("duration_sec"), bool) \
                and raw["duration_sec"] > 0:
            seconds = float(raw["duration_sec"])
            candidate = int(round(seconds * fps))
            if candidate <= 0 or not math.isclose(seconds * fps, candidate, abs_tol=1e-6):
                fail(f"{shot_id}: duration_sec {seconds} does not land on an integer frame at {fps} fps")
            frames = candidate
        explicit_frames.append(frames)

        shots.append(shot)

    min_frames = int(defaults.get("min_frames", 24))

    if total_sec is not None:
        if not isinstance(total_sec, (int, float)) or total_sec <= 0:
            fail("--total-sec must be a positive number")
        total_frames = int(round(float(total_sec) * fps))
        if not math.isclose(float(total_sec) * fps, total_frames, abs_tol=1e-6):
            fail(f"--total-sec {total_sec} does not land on an integer frame at {fps} fps")
        known = sum(f for f in explicit_frames if f)
        if known > total_frames:
            fail(f"explicit shot durations ({known} frames) exceed --total-sec ({total_frames} frames)")
        pending = [i for i, f in enumerate(explicit_frames) if not f]
        if pending:
            weights = []
            for i in pending:
                base = defaults["shot_size_seconds"].get(shots[i]["shot_size"], defaults["base_duration_sec"])
                dialogue = shots[i].get("dialogue") or ""
                dialogue_len = len(dialogue) if isinstance(dialogue, str) else 0
                weights.append(base + 0.02 * dialogue_len)
            share = distribute_frames(total_frames - known, weights, min_frames)
            for slot, index in enumerate(pending):
                explicit_frames[index] = share[slot]
                ctx.infer(shots[index], shots[index]["id"], "duration_frames", share[slot],
                          "distribute:--total-sec")
        elif known != total_frames:
            fail(f"explicit shot durations sum to {known} frames but --total-sec is {total_frames} frames")
    else:
        for index, frames in enumerate(explicit_frames):
            if frames:
                continue
            base = defaults["shot_size_seconds"].get(shots[index]["shot_size"], defaults["base_duration_sec"])
            frames = max(min_frames, int(round(base * fps)))
            explicit_frames[index] = frames
            ctx.infer(shots[index], shots[index]["id"], "duration_frames", frames,
                      f"default:shot_size={shots[index]['shot_size']}")

    for index, frames in enumerate(explicit_frames):
        if not frames:
            fail(f"{shots[index]['id']}: no duration resolved")
        shots[index]["duration_frames"] = frames

    ctx.raise_if_errors()

    assumptions = []
    seen_keys = set()
    for entry in list(raw_doc.get("assumptions") or []) + ctx.assumptions:
        if not isinstance(entry, dict):
            continue
        key = (entry.get("shot_id"), entry.get("field"))
        if key in seen_keys:
            continue
        seen_keys.add(key)
        assumptions.append(entry)

    contract = {
        "schema_version": SCHEMA_VERSION,
        "project_id": raw_doc.get("project_id") or "previz",
        "source_format": fmt,
        "fps": fps,
        "width": width,
        "height": height,
        "shots": shots,
        "assumptions": assumptions,
    }
    return contract


def format_value(value):
    if isinstance(value, (dict, list)):
        return json.dumps(value, ensure_ascii=False)
    return "" if value is None else str(value)


def write_review(path, contract, source):
    lines = [
        "# Ingest 复核",
        "",
        f"- 输入：`{source}`",
        f"- 格式：`{contract.get('source_format', '')}`",
        f"- 镜头数：{len(contract['shots'])}",
        f"- 帧率 / 分辨率：{contract['fps']} fps / {contract['width']}x{contract['height']}",
        f"- 推断字段数：{len(contract.get('assumptions') or [])}",
        "",
        "| 镜号 | 原编号 | 字段 | 补全值 | 依据 |",
        "|---|---|---|---|---|",
    ]
    for shot in contract["shots"]:
        inferred = shot.get("inferred") or {}
        if not inferred:
            lines.append(f"| {shot['id']} | {shot.get('source_label', '')} | - | - | 全部为显式字段 |")
            continue
        for field in sorted(inferred):
            lines.append(
                f"| {shot['id']} | {shot.get('source_label', '')} | {field} | "
                f"{format_value(lookup_path(shot, field))} | {inferred[field]} |"
            )
    lines.append("")
    lines.append("> 上述字段来自默认值或推导。确认或修正后再开始建模。")
    target = Path(path)
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text("\n".join(lines) + "\n", encoding="utf-8")


def ingest(path, fmt="auto", total_sec=None, strict=False, defaults_path=None,
           review_path=None, out_path=None):
    defaults = load_defaults(defaults_path)
    raw_doc, resolved = parse_input(path, fmt)
    contract = build_contract(raw_doc, resolved, total_sec, strict, defaults)
    if out_path:
        save_json(out_path, contract)
    review = review_path
    if review is None and out_path:
        review = str(Path(out_path).with_name("ingest_review.md"))
    if review:
        write_review(review, contract, path)
    return {
        "shots": len(contract["shots"]),
        "format": resolved,
        "fps": contract["fps"],
        "total_frames": sum(shot["duration_frames"] for shot in contract["shots"]),
        "assumptions": len(contract.get("assumptions") or []),
        "out": out_path,
        "review": review,
    }


# --------------------------------------------------------------------------
# normalize / split / verify
# --------------------------------------------------------------------------

def normalize(document):
    fps = document.get("fps")
    width = document.get("width")
    height = document.get("height")
    if not isinstance(fps, int) or fps <= 0:
        fail("fps must be a positive integer")
    if not isinstance(width, int) or width <= 0 or not isinstance(height, int) or height <= 0:
        fail("width and height must be positive integers")
    shots = document.get("shots")
    if not isinstance(shots, list) or not shots:
        fail("shots must be a non-empty ordered array")
    output = []
    seen_ids, seen_files = set(), set()
    cursor = 0
    for index, raw in enumerate(shots, 1):
        if not isinstance(raw, dict):
            fail(f"shot {index} must be an object")
        shot_id = str(raw.get("id", "")).strip()
        if not shot_id or not re.fullmatch(r"[A-Za-z0-9_.-]+", shot_id):
            fail(f"shot {index} has invalid stable id {shot_id!r}")
        if shot_id in seen_ids:
            fail(f"duplicate shot id {shot_id}")
        seen_ids.add(shot_id)
        if "duration_frames" in raw:
            frames = raw["duration_frames"]
            if not isinstance(frames, int) or isinstance(frames, bool) or frames <= 0:
                fail(f"{shot_id}: duration_frames must be a positive integer")
        else:
            seconds = raw.get("duration_sec")
            if not isinstance(seconds, (int, float)) or isinstance(seconds, bool) or seconds <= 0:
                fail(f"{shot_id}: provide duration_frames or positive duration_sec")
            frames = int(round(seconds * fps))
            if frames <= 0 or not math.isclose(seconds * fps, frames, abs_tol=1e-6):
                fail(f"{shot_id}: duration_sec does not land on an integer frame at {fps} fps")
        start_frame = cursor + 1
        end_frame = cursor + frames
        cursor = end_frame
        export_file = str(raw.get("export_file") or f"{index:02d}_{shot_id}.mp4")
        if Path(export_file).name != export_file or not export_file.endswith(".mp4"):
            fail(f"{shot_id}: export_file must be a flat .mp4 filename")
        if export_file in seen_files:
            fail(f"duplicate export_file {export_file}")
        seen_files.add(export_file)
        axis = raw.get("axis")
        if axis is not None:
            if not isinstance(axis, dict) or axis.get("side", "A") not in ("A", "B", "on_axis"):
                fail(f"{shot_id}: axis.side must be A, B or on_axis")
        item = dict(raw)
        item.update({
            "ordinal": index,
            "start_frame": start_frame,
            "end_frame": end_frame,
            "duration_frames": frames,
            "duration_sec": frames / fps,
            "timecode_in": timecode((start_frame - 1) / fps),
            "timecode_out": timecode(end_frame / fps),
            "export_file": export_file,
        })
        output.append(item)

    assumptions = []
    seen = set()
    for entry in document.get("assumptions") or []:
        if isinstance(entry, dict):
            key = (entry.get("shot_id"), entry.get("field"))
            if key not in seen:
                seen.add(key)
                assumptions.append(entry)
    for shot in output:
        for field, reason in sorted((shot.get("inferred") or {}).items()):
            key = (shot["id"], field)
            if key in seen:
                continue
            seen.add(key)
            assumptions.append({
                "shot_id": shot["id"],
                "field": field,
                "value": lookup_path(shot, field),
                "reason": reason,
            })

    return {
        "schema_version": SCHEMA_VERSION,
        "project_id": document.get("project_id", "previz"),
        "fps": fps,
        "width": width,
        "height": height,
        "total_frames": cursor,
        "total_duration_sec": cursor / fps,
        "total_timecode": timecode(cursor / fps),
        "assumptions": assumptions,
        "shots": output,
    }


def probe(path):
    command = [
        "ffprobe", "-v", "error", "-select_streams", "v:0", "-count_frames",
        "-show_entries", "stream=width,height,r_frame_rate,nb_frames,nb_read_frames",
        "-of", "json", str(path),
    ]
    result = subprocess.run(command, capture_output=True, text=True)
    if result.returncode:
        fail(f"ffprobe failed for {path}: {result.stderr.strip()}")
    streams = json.loads(result.stdout).get("streams") or []
    if not streams:
        fail(f"no video stream in {path}")
    stream = streams[0]
    frames = stream.get("nb_read_frames") or stream.get("nb_frames")
    if frames in (None, "N/A"):
        fail(f"cannot determine frame count for {path}")
    return {
        "frames": int(frames),
        "fps": Fraction(stream["r_frame_rate"]),
        "width": int(stream["width"]),
        "height": int(stream["height"]),
    }


def check_clip(path, shot, manifest):
    info = probe(path)
    problems = []
    if info["frames"] != shot["duration_frames"]:
        problems.append(f"frames {info['frames']} != {shot['duration_frames']}")
    if info["fps"] != Fraction(manifest["fps"], 1):
        problems.append(f"fps {info['fps']} != {manifest['fps']}")
    if (info["width"], info["height"]) != (manifest["width"], manifest["height"]):
        problems.append("resolution mismatch")
    if problems:
        fail(f"{path}: " + ", ".join(problems))
    return info


def require_tools():
    for tool in ("ffmpeg", "ffprobe"):
        if not shutil.which(tool):
            fail(f"{tool} is required on PATH")


def run(command):
    result = subprocess.run(command, capture_output=True, text=True)
    if result.returncode:
        fail(f"command failed: {' '.join(map(str, command))}\n{result.stderr[-4000:]}")


def split(manifest, master, output_dir, overwrite=False):
    require_tools()
    master_info = probe(master)
    if master_info["frames"] != manifest["total_frames"]:
        fail(f"master frames {master_info['frames']} != manifest {manifest['total_frames']}")
    if master_info["fps"] != Fraction(manifest["fps"], 1):
        fail("master fps does not match manifest")
    if (master_info["width"], master_info["height"]) != (manifest["width"], manifest["height"]):
        fail("master resolution does not match manifest")
    output_dir = Path(output_dir)
    output_dir.mkdir(parents=True, exist_ok=True)
    for shot in manifest["shots"]:
        output = output_dir / shot["export_file"]
        if output.exists() and not overwrite:
            check_clip(output, shot, manifest)
            continue
        temp = output.with_suffix(".tmp.mp4")
        start = shot["start_frame"] - 1
        end = shot["end_frame"] - 1
        run([
            "ffmpeg", "-y", "-loglevel", "error", "-i", str(master),
            "-vf", f"select='between(n,{start},{end})',setpts=PTS-STARTPTS",
            "-frames:v", str(shot["duration_frames"]), "-an",
            "-c:v", "libx264", "-preset", "fast", "-crf", "18", "-pix_fmt", "yuv420p",
            "-r", str(manifest["fps"]), str(temp),
        ])
        check_clip(temp, shot, manifest)
        temp.replace(output)
    concat = output_dir / "shots.concat"
    concat.write_text("".join(f"file '{shot['export_file']}'\n" for shot in manifest["shots"]), encoding="utf-8")
    rebuilt = output_dir / "master.mp4"
    temp_master = output_dir / "master.tmp.mp4"
    run([
        "ffmpeg", "-y", "-loglevel", "error", "-f", "concat", "-safe", "0",
        "-i", str(concat), "-an", "-c:v", "libx264", "-preset", "fast", "-crf", "18",
        "-pix_fmt", "yuv420p", "-r", str(manifest["fps"]), str(temp_master),
    ])
    info = probe(temp_master)
    if info["frames"] != manifest["total_frames"]:
        fail(f"rebuilt master frames {info['frames']} != manifest {manifest['total_frames']}")
    temp_master.replace(rebuilt)
    return {"shots": len(manifest["shots"]), "master": str(rebuilt), "frames": info["frames"]}


def verify(manifest, directory, master=None):
    directory = Path(directory)
    checked = []
    for shot in manifest["shots"]:
        path = directory / shot["export_file"]
        if not path.exists():
            fail(f"missing {path}")
        check_clip(path, shot, manifest)
        checked.append(shot["id"])
    if master:
        info = probe(master)
        if info["frames"] != manifest["total_frames"]:
            fail(f"master frames {info['frames']} != manifest {manifest['total_frames']}")
        if info["fps"] != Fraction(manifest["fps"], 1):
            fail("master fps does not match manifest")
        if (info["width"], info["height"]) != (manifest["width"], manifest["height"]):
            fail("master resolution does not match manifest")
    return {"verified_shots": checked, "total_frames": manifest["total_frames"]}


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)

    ing = sub.add_parser("ingest", help="loose storyboard -> contract json")
    ing.add_argument("input")
    ing.add_argument("-o", "--out", required=True)
    ing.add_argument("--format", default="auto",
                     choices=["auto", "text", "csv", "mdtable", "json"])
    ing.add_argument("--review", help="human-review markdown path")
    ing.add_argument("--total-sec", type=float, help="distribute this total duration")
    ing.add_argument("--strict", action="store_true", help="reject any inferred field")
    ing.add_argument("--defaults", help="json file overriding the default table")

    norm = sub.add_parser("normalize")
    norm.add_argument("storyboard")
    norm.add_argument("-o", "--out", required=True)

    spl = sub.add_parser("split")
    spl.add_argument("manifest")
    spl.add_argument("master")
    spl.add_argument("-o", "--output-dir", required=True)
    spl.add_argument("--overwrite", action="store_true")

    ver = sub.add_parser("verify")
    ver.add_argument("manifest")
    ver.add_argument("directory")
    ver.add_argument("--master")

    args = parser.parse_args()
    try:
        if args.command == "ingest":
            result = ingest(
                args.input,
                fmt=args.format,
                total_sec=args.total_sec,
                strict=args.strict,
                defaults_path=args.defaults,
                review_path=args.review,
                out_path=args.out,
            )
        elif args.command == "normalize":
            manifest = normalize(load_json(args.storyboard))
            save_json(args.out, manifest)
            result = {
                "shots": len(manifest["shots"]),
                "frames": manifest["total_frames"],
                "duration": manifest["total_timecode"],
                "assumptions": len(manifest.get("assumptions") or []),
            }
        elif args.command == "split":
            result = split(load_json(args.manifest), args.master, args.output_dir, args.overwrite)
        else:
            result = verify(load_json(args.manifest), args.directory, args.master)
        print(json.dumps(result, ensure_ascii=False, indent=2))
    except (ValueError, OSError, json.JSONDecodeError) as error:
        print(f"ERROR: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
