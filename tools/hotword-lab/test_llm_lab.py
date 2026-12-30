import json
import tempfile
import unittest
from datetime import date
from pathlib import Path
from unittest.mock import patch

import llm_lab as lab
from mine import Row


class ModelLabTests(unittest.TestCase):
    def test_windows_exclude_sensitive_and_whole_records(self):
        texts = [
            "这是一段包含门牌号和住址的听写",
            "邮件 foo@example.org 和电话",
            "普通的语音输入文本用于片段测试" * 5,
        ]
        samples = lab.fragments([Row(date(2026, 7, 1), t, t) for t in texts])
        self.assertEqual(len(samples), 1)
        self.assertEqual(len(samples[0]), 30)
        self.assertNotEqual(lab.window("短记录也只展示局部", 0), "短记录也只展示局部")

    def test_only_retain_cited_words_and_attested_direction(self):
        tagged = [
            ["板壳模型", 1, "板鞘模型"],
            ["板壳模型", 1, "凭空编造"],
            ["CI", 2, ""],
            ["虚构", 1, ""],
            ["板壳模型", 4, ""],
        ]
        batch = ["板鞘模型 | 板壳模型", "CICD"]
        rows = [
            Row(date(2026, 7, 1), "板鞘模型", "板壳模型"),
            Row(date(2026, 7, 2), "板壳模型", "板鞘模型"),
        ]
        found = lab.found_terms([(tagged, batch)], rows)
        self.assertEqual(len(found), 1)
        self.assertEqual(found[0]["aliases"], {"板鞘模型": 1})
        self.assertEqual(found[0]["votes"], 1)
        self.assertFalse(lab.eligible_discovery(found, [], set()))

    def test_judge_requires_every_row_exactly_once(self):
        data = lab.decode_answer('[2,1,"待核"],\n[1,0,"暂缓"]')
        grades = lab.judged([{}, {}], data)
        self.assertEqual([t["grade"] for t in grades], [0, 1])
        with self.assertRaises(ValueError):
            lab.judged([{}, {}], data[:1])
        with self.assertRaises(ValueError):
            lab.judged([{}, {}], data + [data[0]])
        with self.assertRaises(json.JSONDecodeError):
            lab.decode_answer('[[1,0,""]')

    def test_cache_never_changes_target_or_sends_in_offline_mode(self):
        ep = {
            "apiKey": "not-a-real-key",
            "model": "test",
            "baseUrl": "http://localhost",
        }
        calls = [("batch", ("system", "private context", 50))]
        with tempfile.TemporaryDirectory() as d, patch.object(lab, "chat") as chat:
            folder = Path(d)
            chat.return_value = {"answer": [1], "model": "test", "usage": {}}
            self.assertEqual(lab.execute(ep, folder, calls, True), [[1]])
            self.assertEqual(lab.execute(ep, folder, calls, False), [[1]])
            with self.assertRaises(ValueError):
                lab.execute(dict(ep, model="other"), folder, calls, True)
            with self.assertRaises(ValueError):
                lab.execute(ep, folder, [("missing", calls[0][1])], False)
            self.assertEqual(chat.call_count, 1)
            cache = (folder / "batch.json").read_text()
            self.assertNotIn("private context", cache)
            self.assertNotIn(ep["apiKey"], cache)

    def test_phrase_counts_and_duplicate_spacing(self):
        row = Row(date(2026, 7, 1), "work tree 支座反力", "WorkTree 支座反力，支座反力")
        numbers = lab.evaluate(["WorkTree", "支座反力"], [row])
        self.assertEqual((numbers["present"], numbers["missing"]), (2, 1))
        self.assertEqual((numbers["target_count"], numbers["shortfall"]), (3, 2))
