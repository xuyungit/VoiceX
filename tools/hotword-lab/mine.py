# /// script
# requires-python = ">=3.11,<3.15"
# dependencies = ["jieba==0.42.1", "pypinyin==0.55.0", "rapidfuzz==3.14.6"]
# ///
"""Read VoiceX history locally. Never change the profile or contact a provider."""

import argparse
import json
import logging
import math
import os
import re
import sqlite3
import sys
import unicodedata
from collections import Counter, defaultdict
from contextlib import closing
from dataclasses import dataclass
from datetime import date, datetime
from difflib import SequenceMatcher
from functools import lru_cache
from pathlib import Path

import jieba
from pypinyin import lazy_pinyin
from rapidfuzz.distance import Levenshtein

HAN = re.compile(r"[一-鿿]+")
LATIN = re.compile(r"[a-zA-Z][a-zA-Z0-9]{1,23}")
BLOCK = re.compile(r"[一-鿿]+|[a-zA-Z0-9_]+")
UNIT = re.compile(r"[一-鿿]|[a-zA-Z0-9_]+|[^\s]")
PRIVATE = re.compile(
    r"https?://[^\s，。]+|[\w.+-]+@[\w.-]+|(?:[a-zA-Z]:[\\/]|/)[\w./\\-]+|[a-zA-Z0-9_-]{25,}"
)
MAX_HAN = 6
REVIEW_FLAGS = {"含数字", "反向变化", "现有替换"}
jieba.setLogLevel(logging.ERROR)


@dataclass(frozen=True)
class Row:
    day: date
    raw: str
    text: str
    source: str = ""
    edit: str = ""
    llm: bool = False

    @property
    def final(self):
        return self.edit or self.text


def profile():
    if sys.platform == "darwin":
        root = Path.home() / "Library/Application Support"
    elif sys.platform == "win32":
        root = Path(os.environ["APPDATA"])
    else:
        raise ValueError("请用 --db 指定 voicex.db")
    return root / "com.voicex.app/voicex.db"


def read_db(path, cutoff):
    def local_day(stamp):
        return datetime.fromisoformat(stamp).astimezone().date()

    with closing(sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True)) as db:
        db.execute("BEGIN")
        # Only request the two settings we need. Do not read provider credentials.
        words, rules = db.execute("""
            SELECT json_extract(value,'$.dictionaryText'), json_extract(value,'$.replacementRules')
            FROM user_config WHERE key='app_settings'
        """).fetchone() or ("", None)
        existing = list(
            dict.fromkeys(w.strip() for w in (words or "").splitlines() if w.strip())
        )
        replacements = {
            (r["keyword"].casefold(), r["replacement"].casefold())
            for r in json.loads(rules or "[]")
            if r["enabled"] and r["matchMode"] in ("exact", "contains")
        }
        rows = []
        for stamp, raw, text, edit, kind, edited_at, conflict, llm in db.execute("""
            SELECT timestamp, original_text, text, edited_text, edit_source, edited_at,
                   has_edit_conflict, llm_invoked FROM history_record
            WHERE is_final=1 AND error_code=0 AND trim(text)<>''
              AND mode IN ('assistant_hands_free','assistant_push_to_talk',
                           'assistant','assistant_corrected')
            ORDER BY timestamp,id
        """):
            day = local_day(stamp)
            # Ignore edits made after the training window, even to older records.
            if (
                conflict
                or kind not in ("manual", "observed")
                or not (edit or "").strip()
                or (
                    cutoff
                    and day < cutoff
                    and (not edited_at or local_day(edited_at) >= cutoff)
                )
            ):
                kind, edit = "", ""
            rows.append(Row(day, raw or text, text, kind, edit, bool(llm)))
    return rows, existing, replacements


def clean(text):
    return PRIVATE.sub(" ", unicodedata.normalize("NFKC", text))


def grams(text, start=2, end=MAX_HAN):
    for block in BLOCK.findall(clean(text)):
        if HAN.fullmatch(block):
            for size in range(start, min(end, len(block)) + 1):
                for i in range(len(block) - size + 1):
                    yield block[i : i + size]
        elif LATIN.fullmatch(block):
            yield block.casefold()


def bounded(text):
    for block in HAN.findall(clean(text)):
        tokens = jieba.lcut(block, HMM=False)
        for i in range(len(tokens)):
            term = ""
            for j in range(i, len(tokens)):
                term += tokens[j]
                if len(term) > MAX_HAN:
                    break
                if len(term) > 1:
                    yield term


def dictionary():
    with jieba.Tokenizer().get_dict_file() as f:
        for line in f:
            word, freq, tag = line.decode().split()
            yield word, (int(freq), tag)


def entropy(counts):
    total = counts.total()
    return -sum(n / total * math.log2(n / total) for n in counts.values() if n)


def discover(rows):
    """Chinese dictionary terms plus cohesive strings with varied boundaries."""
    freq, spelling, whole = Counter(), defaultdict(Counter), Counter()
    for row in rows:
        freq.update(grams(row.final, 1, MAX_HAN + 1))
        whole.update(bounded(row.final))
        for w in BLOCK.findall(clean(row.final)):
            if LATIN.fullmatch(w):
                spelling[w.casefold()][w] += 1
    vocab = {w: entry for w, entry in dictionary() if freq[w] >= 3}
    total = sum(n for w, n in freq.items() if len(w) == 1)
    terms, phrases = {}, set()
    for w, n in freq.items():
        if n < 3 or len(w) < 2 or (not w.isascii() and len(w) > MAX_HAN):
            continue
        if w.isascii():
            terms[w] = ("英文", 0)
        elif whole[w] < n * 0.5 or re.search(
            r"^(一|个|颗|条|台|这|很|能|看|去做)|[了得的们着]|(一下|起来|下来|的话|地|里|上|中|到|更)$",
            w,
        ):
            continue
        elif w in vocab:
            base, tag = vocab[w]
            if tag.startswith(("n", "j", "vn")) or (tag in ("v", "d") and base <= 250):
                terms[w] = ("词典", base)
        elif n >= 5 and not re.search(
            "[的了是和在我你他它这那有吗呢就跟把要也个啊们去到]", w
        ):
            cohesion = min(
                n * total / (freq[w[:i]] * freq[w[i:]]) for i in range(1, len(w))
            )
            if cohesion >= 100:
                phrases.add(w)
    left, right = defaultdict(Counter), defaultdict(Counter)
    for w, n in freq.items():
        if w[1:] in phrases:
            left[w[1:]][w[0]] += n
        if w[:-1] in phrases:
            right[w[:-1]][w[-1]] += n
    for w in sorted(phrases):
        for sides in (left, right):
            sides[w][""] = freq[w] - sides[w].total()
        if min(entropy(left[w]), entropy(right[w])) >= 1.4:
            terms[w] = ("新词", 0)
    return terms, {w: c.most_common(1)[0][0] for w, c in spelling.items()}


@lru_cache(maxsize=64000)
def sounds(word):
    return tuple(lazy_pinyin(word))


def relation(old, new):
    if old == new or min(len(old), len(new)) < 2 or any(c.isdigit() for c in old + new):
        return None
    if HAN.fullmatch(new) and HAN.fullmatch(old) and len(old) == len(new):
        if all(x == y or {x, y} <= {"的", "得", "地"} for x, y in zip(old, new)):
            return None
        a, b = sounds(old), sounds(new)
        if a == b:
            return "同音"
        diff = [(x, y) for x, y in zip(a, b) if x != y]
        if len(diff) == 1 and Levenshtein.distance(*diff[0]) == 1:
            return "近音"
    if LATIN.fullmatch(new):
        if LATIN.fullmatch(old) and Levenshtein.normalized_similarity(old, new) >= 0.5:
            return "拼写"
        if (
            HAN.fullmatch(old)
            and len(old) <= MAX_HAN
            and not re.search("[的了个呀我你这那要都]", old)
        ):
            return "中英"


def changes(before, after, terms):
    """Extend single-character diffs within identical flanks to the shortest attested term."""
    if before == after:
        return
    a, b = [UNIT.findall(clean(t).casefold()) for t in (before, after)]
    ops = SequenceMatcher(None, a, b, autojunk=False).get_opcodes()
    for index, (op, i, j, k, end) in enumerate(ops):
        if op != "replace" or max(j - i, end - k) > MAX_HAN:
            continue
        old, new = "".join(a[i:j]), "".join(b[k:end])
        if new in terms and (kind := relation(old, new)):
            yield old, new, kind
            continue
        if not (HAN.fullmatch(old) and HAN.fullmatch(new) and len(old) == len(new)):
            continue
        lo = ops[index - 1][3] if index else k
        hi = ops[index + 1][4] if index + 1 < len(ops) else end
        for size in range(max(2, end - k + 1), MAX_HAN + 1):
            matches = []
            for start in range(max(lo, end - size), min(k, hi - size) + 1):
                w = "".join(b[start : start + size])
                if w in terms and HAN.fullmatch(w):
                    src = "".join(b[start:k]) + old + "".join(b[end : start + size])
                    if kind := relation(src, w):
                        matches.append((src, w, kind))
            if matches:
                if len(matches) == 1:
                    yield matches[0]
                break


def index_rows(rows, terms):
    raw, final, retained = defaultdict(set), defaultdict(set), defaultdict(set)
    changes_by_term = defaultdict(lambda: defaultdict(dict))
    for i, r in enumerate(rows):
        whole = set(bounded(r.raw))
        original = set(grams(r.raw))
        output = set(grams(r.final))
        for w in original.intersection(terms):
            raw[w].add(i)
        for w in output.intersection(terms):
            final[w].add(i)
        for w in original.intersection(output):
            if w in whole or w.isascii():
                retained[w].add(i)
        edited = set(changes(r.text, r.edit, terms)) if r.source else set()
        for pair in changes(r.raw, r.final, terms):
            old, w, kind = pair
            if w not in output or old not in original:
                continue
            stage = r.source if pair in edited else "processed"
            changes_by_term[w][(old, kind)][i] = stage
    return raw, final, changes_by_term, retained


def peer_index(retained):
    peers = defaultdict(list)
    for w, ids in retained.items():
        if len(ids) >= 2 and HAN.fullmatch(w):
            peers[sounds(w)].append(w)
    return peers


def context_matches(w, peers, raw, final, kept, topics, total):
    """Look for retained homophones sharing independent topical words."""
    if not HAN.fullmatch(w):
        return []
    result = []
    for alt in sorted(peers[sounds(w)]):
        if alt == w or len(kept[alt]) > len(final[w]) * 3:
            continue
        retained = kept[alt] - raw[w] - final[w]
        if len(retained) < 2:
            continue
        anchors = Counter(
            t
            for i in final[w] - kept[alt]
            for t in topics[i]
            if w not in t and t not in w and alt not in t and t not in alt
        )
        shared = {
            t
            for t, n in anchors.items()
            if n >= 3 and n * total >= 3 * len(final[w]) * len(final[t])
        }
        hits = Counter(t for i in retained for t in shared.intersection(topics[i]))
        count = sum(not shared.isdisjoint(topics[i]) for i in retained)
        if count >= 2:
            result.append(
                {
                    "alias": alt,
                    "contexts": count,
                    "examples": sorted(hits, key=lambda t: (-hits[t], t))[:3],
                }
            )
    return sorted(result, key=lambda x: -x["contexts"])[:3]


def mine(rows, existing, rules):
    terms, spelling = discover(rows)
    saved = {unicodedata.normalize("NFKC", w).casefold(): w for w in existing}
    terms.update({w: ("已有", 0) for w in saved})
    for _, w in rules:
        if w not in terms and HAN.fullmatch(w) and 2 <= len(w) <= MAX_HAN:
            terms[w] = ("规则", 0)
    raw, final, edits, kept = index_rows(rows, terms)
    peers = peer_index(kept)
    topics = defaultdict(set)
    for w, ids in final.items():
        if 5 <= len(ids) <= len(rows) * 0.12 and terms[w][1] <= 300:
            for i in ids:
                topics[i].add(w)
    last = max(r.day for r in rows)
    result = []
    for w, (origin, base) in terms.items():
        ids = final[w]
        days = {rows[i].day for i in ids}
        if w not in saved and (len(days) < 2 or len(ids) < 3):
            continue
        evidence = []
        stages = {}
        changed = set()
        for (old, kind), occ in sorted(
            edits[w].items(), key=lambda x: (-len(x[1]), x[0])
        ):
            rule = any(old in src and w in dest for src, dest in rules)
            changed.update(occ)
            if not rule:
                # Multiple aliases in a single utterance still give one vote.
                for i, stage in occ.items():
                    if stage != "processed" or i not in stages:
                        stages[i] = stage
            evidence.append(
                dict(
                    alias=old,
                    kind=kind,
                    count=len(occ),
                    days=len({rows[i].day for i in occ}),
                    rule=rule,
                    retained=len(kept[old] - ids),
                    reverse=sum(
                        len(x) for (src, _), x in edits[old].items() if src == w
                    ),
                    **Counter(occ.values()),
                )
            )
        if w not in saved and base > 600:
            continue
        context = context_matches(w, peers, raw, final, kept, topics, len(rows))
        support = Counter(stages.values())
        active = len({rows[i].day for i in stages})
        recent = sum(2 ** (-(last - rows[i].day).days / 60) for i in sorted(ids))
        spread = math.log1p(len(days)) * math.log1p(recent)
        # Heuristic review order, not a probability. Keep weak hints separate.
        specific = 1 / (1 + base / 120)
        if origin == "新词":
            specific = 0.65
        weight = support["processed"] + 2 * support["observed"] + 3 * support["manual"]
        score = math.log1p(spread) * specific**0.5
        score += math.log1p(weight) * (1 + math.log1p(active))
        if context:
            score += 0.6 * math.log1p(context[0]["contexts"])
        flags = []
        if any(c.isdigit() for c in w):
            flags.append("含数字")
        if any(e["rule"] for e in evidence):
            flags.append("现有替换")
        if any(e["reverse"] for e in evidence):
            flags.append("反向变化")
        if any(e["retained"] >= max(3, e["count"]) for e in evidence):
            flags.append("原词也常用")
        if w in saved and not (
            LATIN.fullmatch(w) or (HAN.fullmatch(w) and 2 <= len(w) <= MAX_HAN)
        ):
            flags.append("未覆盖此写法")
        elif not raw[w]:
            flags.append("原始未见")
        if w in saved:
            group = "已有"
        elif REVIEW_FLAGS.intersection(flags):
            group = "核对"
        elif (
            active >= 2
            or support["manual"]
            or support["observed"]
            or any(c["alias"] == e["alias"] for c in context for e in evidence)
        ) and len(raw[w]) >= 2:
            group = "优先"
        elif context or evidence:
            group = "核对"
        else:
            group = "词频"
        result.append(
            {
                "word": saved.get(w, spelling.get(w, w)),
                "group": group,
                "origin": origin,
                "score": round(score, 3),
                "raw": len(raw[w]),
                "final": len(ids),
                "days": len(days),
                "recent": sum((last - rows[i].day).days < 30 for i in ids),
                "changed": len(changed),
                "support": dict(support),
                "evidence": evidence,
                "context": context,
                "flags": flags,
            }
        )
    return sorted(result, key=lambda x: (-x["score"], x["word"]))


def describe(rows):
    return {
        "start": min(r.day for r in rows).isoformat(),
        "end": max(r.day for r in rows).isoformat(),
        "rows": len(rows),
        "raw_chars": sum(len(r.raw) for r in rows),
        "processed": sum(r.text != r.raw for r in rows),
        "invoked": sum(r.llm for r in rows),
        "manual": sum(r.source == "manual" for r in rows),
        "observed": sum(r.source == "observed" for r in rows),
    }


def compare(terms, future):
    """Same budget, same candidate pool. Count unique (record, term) pairs."""
    selected = [t for t in terms if t["group"] == "优先"]
    eligible = [
        t
        for t in terms
        if t["group"] != "已有" and not REVIEW_FLAGS.intersection(t["flags"])
    ]
    by_freq = sorted(eligible, key=lambda t: (-t["final"], t["word"]))[: len(selected)]
    stats = {}
    for method, items in (("priority", selected), ("frequency", by_freq)):
        keys = {t["word"].casefold() for t in items}
        found = set()
        present = missing = aligned = target_count = shortfall = 0
        for r in future:
            out = Counter(w for w in grams(r.final) if w in keys)
            if not out:
                continue
            raw = Counter(w for w in grams(r.raw) if w in keys)
            found.update(out)
            present += len(out)
            target_count += out.total()
            shortfall += (out - raw).total()
            gaps = out.keys() - raw.keys()
            missing += len(gaps)
            if gaps:
                aligned += len(
                    gaps.intersection(w for _, w, _ in changes(r.raw, r.final, keys))
                )
        stats[method] = {
            "words": [t["word"] for t in items],
            "distinct": len(found),
            "present": present,
            "missing": missing,
            "aligned": aligned,
            "target_count": target_count,
            "shortfall": shortfall,
        }
    return stats


def write_report(out, report, *, refresh=False):
    template = Path(__file__).with_name("review.html").read_text(encoding="utf-8")
    data = json.dumps(report, ensure_ascii=False, sort_keys=True)
    page = template.replace("__DATA__", data.replace("<", "\\u003c"))
    out.mkdir(mode=0o700, parents=True, exist_ok=refresh)
    (out / "report.json").write_text(data + "\n", encoding="utf-8")
    (out / "review.html").write_text(page, encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--db", type=Path, help="VoiceX SQLite 文件，默认使用当前用户的正式库"
    )
    parser.add_argument("--out", type=Path, required=True, help="输出到新目录")
    parser.add_argument(
        "--holdout-from",
        type=date.fromisoformat,
        help="从该本地日期开始只做回测，YYYY-MM-DD",
    )
    args = parser.parse_args()
    if args.out.exists():
        parser.error("请指定尚不存在的输出目录，以免覆盖旧实验。")
    cutoff = args.holdout_from
    rows, existing, rules = read_db(args.db or profile(), cutoff)
    train = [r for r in rows if not cutoff or r.day < cutoff]
    test = [r for r in rows if cutoff and r.day >= cutoff]
    if not train or (cutoff and not test):
        parser.error("训练集或指定的回测集没有成功听写记录，请检查日期和数据库。")
    terms = mine(train, existing, rules)
    report = {
        "train": describe(train),
        "groups": dict(Counter(t["group"] for t in terms)),
        "terms": terms,
    }
    if test:
        report.update(test=describe(test), comparison=compare(terms, test))
    write_report(args.out, report)
    print(f"训练 {len(train)} 条，留出 {len(test)} 条。", report["groups"])
    print((args.out / "review.html").resolve())


if __name__ == "__main__":
    main()
