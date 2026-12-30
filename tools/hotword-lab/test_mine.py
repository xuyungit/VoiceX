import json
import sqlite3
import tempfile
import unittest
from datetime import date
from pathlib import Path

from mine import (
    Row,
    changes,
    compare,
    context_matches,
    grams,
    mine,
    read_db,
    write_report,
)


class MiningTests(unittest.TestCase):
    def test_data_scope_and_late_edits(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "voice test.db"
            db = sqlite3.connect(path)
            db.executescript("""
                CREATE TABLE user_config(key,value);
                INSERT INTO user_config VALUES ('app_settings','{"dictionaryText":" 支座 " }');
                CREATE TABLE history_record(id,timestamp,original_text,text,edited_text,
                    edit_source,edited_at,has_edit_conflict,llm_invoked,mode,is_final,error_code);
                INSERT INTO history_record VALUES
                  (1,'2026-07-01','制作','支座','石桥','manual','2026-07-03',0,1,'assistant',1,0),
                  (2,'2026-07-01',NULL,'反力','反例','observed','2026-07-01',1,0,'assistant',1,0),
                  (3,'2026-07-01','原文','en',NULL,NULL,NULL,0,1,'translate_en_hands_free',1,0),
                  (4,'2026-07-01',NULL,'失败',NULL,NULL,NULL,0,0,'assistant',1,1),
                  (5,'2026-07-01',NULL,'中间',NULL,NULL,NULL,0,0,'assistant',0,0);
            """)
            db.close()
            before = path.read_bytes()
            rows, words, _ = read_db(path, date(2026, 7, 2))
            self.assertEqual(words, ["支座"])
            self.assertEqual(
                [(r.raw, r.final) for r in rows], [("制作", "支座"), ("反力", "反力")]
            )
            self.assertEqual(read_db(path, None)[0][0].final, "石桥")
            self.assertEqual(path.read_bytes(), before)

    def test_context_extension_and_protected_differences(self):
        terms = {"弯矩", "用得", "zx4", "测点", "api", "反力"}
        self.assertEqual(
            list(changes("校核弯距，API", "校核弯矩，api", terms)),
            [("弯距", "弯矩", "同音")],
        )
        self.assertFalse(list(changes("用的 ZX3", "用得 ZX4", terms)))
        self.assertFalse(list(changes("增加两个", "增加两个测点", terms)))
        self.assertFalse(list(changes("这里讨论返利", "这里讨论成本", terms)))
        self.assertIn(
            "反力",
            set(grams("桥梁结构的设计需要充分考虑各个支座反力在不同荷载状态下的变化")),
        )
        self.assertNotIn("api", set(grams("rapid https://example.com/api")))

    def test_provenance_rules_and_deduplication(self):
        rows = [
            Row(date(2026, 7, 1), "返利，返利", "反力，反力"),
            Row(date(2026, 7, 2), "制作", "制作", "manual", "支座"),
            Row(date(2026, 7, 3), "制作", "支座", "observed", "制作"),
            Row(date(2026, 7, 4), "制作", "制作", "observed", "支座"),
        ]
        terms = {t["word"]: t for t in mine(rows, ["反力", "支座"], {("返利", "反力")})}
        self.assertEqual(terms["反力"]["changed"], 1)
        self.assertFalse(terms["反力"]["support"])
        self.assertEqual(terms["支座"]["support"], {"manual": 1, "observed": 1})
        self.assertEqual(terms["支座"]["group"], "已有")

    def test_retained_homophones_need_shared_context(self):
        raw = {"反力": {0, 1, 2}}
        final = {"反力": {0, 1, 2}, "荷载": {0, 1, 2, 3, 4}}
        topics = {i: {"荷载"} for i in range(5)}
        topics[5] = {"商场"}
        peers = {("fan", "li"): ["返利"]}
        hits = context_matches(
            "反力", peers, raw, final, {"返利": {3, 4, 5}}, topics, 100
        )
        self.assertEqual(hits, [{"alias": "返利", "contexts": 2, "examples": ["荷载"]}])
        self.assertFalse(
            context_matches("反力", peers, raw, final, {"返利": {3, 5}}, topics, 100)
        )

    def test_compare_separates_mentions_from_rows(self):
        rows = [Row(date.today(), "弯矩、弯距", "弯矩、弯矩")]
        term = {"group": "优先", "word": "弯矩", "final": 4, "flags": []}
        result = compare([term], rows)["priority"]
        self.assertEqual((result["present"], result["missing"]), (1, 0))
        self.assertEqual((result["target_count"], result["shortfall"]), (2, 1))

    def test_private_report_escapes_embedded_markup(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "report"
            report = {"word": "</script><script>alert(1)</script>"}
            write_report(out, report)
            self.assertNotIn(
                report["word"], (out / "review.html").read_text(encoding="utf-8")
            )
            self.assertEqual(
                json.loads((out / "report.json").read_text(encoding="utf-8")), report
            )
            with self.assertRaises(FileExistsError):
                write_report(out, {})


if __name__ == "__main__":
    unittest.main()
