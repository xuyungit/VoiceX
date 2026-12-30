"""Inspect every edit from a previous hotword experiment independently."""

import argparse
import json
import re
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from datetime import date
from difflib import SequenceMatcher
from pathlib import Path

import llm_lab as lab
import mine

PROMPT_TEMPLATE = (
    lab.COMMON
    + """
独立分析一次听写的全部后改，不能假定每次修改都是纠错。各词组按[原始ASR,实际输出,后改结果]排列。为保护隐私，仅提供经本地摘取的短词和字符变化结构。结构中依次为删掉与补入的字符类型，字母记A、汉字记汉、数字记0、标点记点、空白记空；词组或个别字段缺失时不推断原文，不提供未出现的具体词。若只有结构，按结构判断即可。手动修改可信度较高，监控修改可能误截输入框、混入别的文本或未打完。着重比较实际输出与后改，再回看原始ASR。
请找出每处被改对且适合提升第一步识别的完整词，包括专名、中英混合、行业短语、协议、缩写、项目编号、技术用语。同音、跨语言、单字补全也要考虑。只需一次证据，无词频门槛。找出所有独立词，不粘连修饰语。不要提名没改过的词。格式变化、润色改坏后恢复原词、纯增写、改意、残片、普通措辞需区分。没有实际词项可返回空列表。
{format}
主类只能是 纠词、格式、改写、增删、恢复、疑似误捕、不确定 之一。逐词判断只能是 推荐、待核、恢复、非纠词 之一。推荐仅用于有上下文支持的ASR误识；可能改变原意、替换词也合理、术语拼写可疑的选待核。前后词各自照抄对应版本，保留大小写和空格，省写的部分要补成原文中的完整词。纯增写时误写为空串。不得臆造标准拼写，不要把上下文抄进理由。"""
)


def read(path):
    return json.loads(path.read_text(encoding="utf-8"))


def snapshot(previous):
    run = read(previous / "run.json")
    db = mine.profile()
    ep = lab.active_endpoint(db)
    rows, existing, rules = mine.read_db(db, date.fromisoformat(run["cutoff"]))
    rows = rows[: run["source"]["rows"]]
    target = [ep["baseUrl"], ep["model"]]
    if lab.fingerprint(rows, existing, rules, target) != run["fingerprint"]:
        raise ValueError("历史、词典或端点与上轮快照不一致")
    return ep, rows, existing, rules


def records(rows):
    counts = Counter()
    for r in rows:
        if r.source:
            counts[r.source] += 1
            yield r.source[0].upper() + f"{counts[r.source]:03}", r


def shape(value):
    def kind(ch):
        if ch.isspace():
            return "空"
        if ch.isdigit():
            return "0"
        if mine.HAN.fullmatch(ch):
            return "汉"
        return "A" if ch.isalpha() else "点"

    return "".join(map(kind, value[:10]))


def cases_for(rows, allow):
    # Unlisted records expose only abstract character edits, never the source text.
    selected = dict(records(rows))
    cases = {}
    for code, row in selected.items():
        pairs = [
            (row.text[a:b], row.edit[c:d])
            for op, a, b, c, d in SequenceMatcher(
                None, row.text, row.edit, autojunk=False
            ).get_opcodes()
            if op != "equal"
        ]
        cases[code] = {
            "来源": "手动" if row.source == "manual" else "监控",
            "结构": [[shape(left), shape(right)] for left, right in pairs],
            "同音替换处数": sum(
                bool(mine.HAN.fullmatch(left))
                and mine.sounds(left) == mine.sounds(right)
                for left, right in pairs
            ),
            "词组": [],
        }
    for line in allow.splitlines():
        code, data = line.split(" ", 1)
        trio = data.split("|")
        row = selected[code]
        if (
            len(trio) != 3
            or not any(trio)
            or any(
                len(w) > 40 or w not in text or (w and not lab.safe(w))
                for w, text in zip(trio, [row.raw, row.text, row.edit])
            )
        ):
            raise ValueError(f"{code} 词组非原文、过长或命中隐私规则")
        cases[code]["词组"].append(trio)
    return cases


def normalize(answer):
    # Some responses wrap the only record or omit the record-level comment.
    if len(answer) == 1 and isinstance(answer[0], list):
        answer = answer[0]
    if len(answer) == 2 and isinstance(answer[1], list):
        answer = [answer[0], "", answer[1]]
    if (
        len(answer) == 3
        and isinstance(answer[2], list)
        and answer[2]
        and isinstance(answer[2][0], str)
    ):
        answer = [*answer[:2], [answer[2]]]
    return answer


def valid(answer):
    return (
        isinstance(answer, list)
        and len(answer) == 3
        and answer[0] in ("纠词", "格式", "改写", "增删", "恢复", "疑似误捕", "不确定")
        and isinstance(answer[1], str)
        and isinstance(answer[2], list)
        and all(
            isinstance(pair, list)
            and len(pair) == 4
            and all(isinstance(v, str) for v in pair)
            and pair[2] in ("推荐", "待核", "恢复", "非纠词")
            for pair in answer[2]
        )
    )


PROMPT = PROMPT_TEMPLATE.format(
    format="只输出一个 JSON 数组 [主类,简短中文判断,[[输出中的误写,后改中的完整词,判断,简短中文理由],...]]。"
)
FLAT = PROMPT_TEMPLATE.format(
    format="""每个词输出一行数组，整体用 JSON 数组包裹。每行6个字符串，依次为主类、简短中文判断、输出中的误写、后改中的完整词、逐词判断、中文理由。
无词项时也必须返回一行，后四个字段为空串。格式示例 [["格式","只改标点","","","",""]]。""",
)


def from_flat(answer):
    if answer and isinstance(answer[0], str):
        answer = [answer]
    if not answer or any(
        not isinstance(row, list)
        or len(row) != 6
        or not all(isinstance(v, str) for v in row)
        for row in answer
    ):
        return normalize(answer)
    return [*answer[0][:2], [row[2:] for row in answer if row[2] or row[3]]]


STRUCTURAL = (
    lab.COMMON
    + """
仅根据这次后改的字符结构和同音替换处数，给出主类与简短理由，不猜测隐去的文字。结构中每对为删除和新增，汉代表汉字、A代表字母、0代表数字、点代表标点、空代表空白。主类选纠词、格式、改写、增删、恢复、疑似误捕、不确定。仅返回两个字符串组成的 JSON 数组，例 ["格式","只有标点变化"]。"""
)


def examine(ep, folder, cases, send):
    def run(item):
        code, payload = item
        for suffix in ("", "-1", "-2", "-a", "-b", "-c"):
            name = code + suffix
            legacy = suffix in ("", "-1", "-2")
            if (legacy or not send) and not (folder / f"{name}.json").exists():
                continue
            try:
                answer = lab.execute(
                    ep,
                    folder,
                    [(name, (PROMPT if legacy else FLAT, lab.encode(payload), 1000))],
                    send,
                )[0]
            except (OSError, RuntimeError, json.JSONDecodeError) as error:
                if not send:
                    raise
                print(name, type(error).__name__, flush=True)
                continue
            answer = normalize(answer) if legacy else from_flat(answer)
            if valid(answer):
                return code, {"cache": name, "answer": answer}
        if not payload["词组"]:
            name = code + "-shape"
            result = lab.execute(
                ep, folder, [(name, (STRUCTURAL, lab.encode(payload), 200))], send
            )[0]
            answer = [*result, []]
            if valid(answer):
                return code, {"cache": name, "answer": answer}
        return code, None

    with ThreadPoolExecutor(max_workers=3) as pool:
        results = dict(pool.map(run, cases.items()))
    invalid = [code for code, result in results.items() if result is None]
    if invalid:
        raise ValueError(f"缺缓存或未获得有效结构 {invalid}")
    return results


def key(word):
    return re.sub(r"[\s._·-]+", "", lab.word_key(word))


def baselines(traditional, previous, existing, rules):
    # Keep even rejected first-round nominations separate from validated ones.
    raw = {
        key(item[0])
        for path in previous.rglob("discover-*.json")
        for item in read(path)["answer"]
        if isinstance(item, list) and item and isinstance(item[0], str)
    }
    return {
        "传统": {key(t["word"]) for t in read(traditional)["terms"]},
        "独立": {key(t["word"]) for t in read(previous / "current-found.json")},
        "曾提名": raw,
        "词典": set(map(key, existing)),
        "替换": {key(word) for pair in rules for word in pair},
    }


def verify(row, trios, before, after):
    if not before or not after:
        return "单边"
    if not any(before in text and after in edit for _, text, edit in trios):
        if any(after in text and before in edit for _, text, edit in trios):
            return "方向相反"
        return "引文不符"
    rx = lab.pattern(after)
    raw, text, final = (len(rx.findall(s)) for s in (row.raw, row.text, row.edit))
    if final <= text:
        return "目标未增加"
    if raw >= final:
        return "原始已足量"
    src = lab.pattern(before)
    if len(src.findall(row.text)) <= len(src.findall(row.edit)):
        return "原词未减少"
    return "方向相符"


def audit(rows, cases, results, pools):
    output = {}
    for code, row in records(rows):
        category, reason, pairs = results[code]["answer"]
        trios = cases[code]["词组"]
        items = []
        for before, after, grade, comment in pairs:
            check = verify(row, trios, before, after)
            prior = [
                name for name, pool in pools.items() if after and key(after) in pool
            ]
            items.append(
                {
                    "before": before,
                    "after": after,
                    "grade": grade,
                    "reason": comment,
                    "check": check,
                    "prior": prior,
                }
            )
        output[code] = {
            "source": row.source,
            "words": trios,
            "category": category,
            "reason": reason,
            "items": items,
        }
    return output


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--previous", type=Path, required=True)
    cli.add_argument(
        "--traditional", type=Path, required=True, help="上轮完整传统候选 report.json"
    )
    cli.add_argument("--out", type=Path, required=True)
    cli.add_argument("--words", type=Path, help="在本机逐项核准的短词对照表")
    mode = cli.add_mutually_exclusive_group()
    mode.add_argument(
        "--prepare",
        action="store_true",
        help="仅本机导出有后改的三版原文，供选取可提交的短词",
    )
    mode.add_argument("--send", nargs=2, metavar=("BASE_URL", "MODEL"))
    mode.add_argument("--cached", action="store_true")
    args = cli.parse_args()
    ep, rows, existing, rules = snapshot(args.previous)
    pools = baselines(args.traditional, args.previous, existing, rules)
    allow = args.words.read_text(encoding="utf-8") if args.words else ""
    if args.prepare and args.words:
        cli.error("导出本地原文时请省略 --words")
    if (args.send or args.cached) and not args.words:
        cli.error("请提供本机核准的词表")
    cases = cases_for(rows, allow)
    print(
        "有词组",
        sum(bool(c["词组"]) for c in cases.values()),
        "仅结构",
        sum(not c["词组"] for c in cases.values()),
    )
    target = [ep["baseUrl"], ep["model"]]
    print(*target, Counter(v["来源"] for v in cases.values()), flush=True)
    args.out.mkdir(parents=True, mode=0o700, exist_ok=True)
    manifest = read(args.previous / "run.json")
    checkpoint = args.out / "run.json"
    if checkpoint.exists() and manifest != read(checkpoint):
        cli.error("当前输出目录属于不同快照，请更换目录")
    if not checkpoint.exists() and not args.cached:
        lab.save(checkpoint, manifest)
    if not args.send and not args.cached:
        if args.prepare:
            # Keep the source out of the request. This file never goes to the gateway.
            edits = {code: [r.raw, r.text, r.edit] for code, r in records(rows)}
            lab.save(args.out / "local-only.json", edits)
            print("仅供本机筛选。local-only.json 含修改记录的完整三版文本。")
            return
        if not args.words:
            print("仅预览规模。--prepare 可导出原文供本机筛选。")
            return
        lab.save(args.out / "requests.json", cases)
        print("仅本机预览。请逐项核准 requests.json 中的短词后再发送。")
        return
    if args.send and args.send != target:
        cli.error("当前模型与目标不一致")
    if cases != read(args.out / "requests.json"):
        cli.error("与本机预览不同，需重新预览")
    cache = args.out / "calls"
    cache.mkdir(mode=0o700, exist_ok=True)
    results = examine(ep, cache, cases, bool(args.send))
    lab.save(args.out / "answers.json", results)
    lab.save(args.out / "audit.json", audit(rows, cases, results, pools))
    print("已逐条完成", len(results))


if __name__ == "__main__":
    main()
