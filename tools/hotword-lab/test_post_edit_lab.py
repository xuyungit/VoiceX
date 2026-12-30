import unittest
from datetime import date

import post_edit_lab as pe
from mine import Row


class PostEditTests(unittest.TestCase):
    def test_only_local_approved_triples_are_sent(self):
        rows = [
            Row(date.today(), "收到原文", "收到原文", "observed", "收到原稿"),
            Row(date.today(), "隐私甲", "隐私甲", "manual", "隐私乙"),
        ]
        requests = pe.cases_for(rows, "O001 原文|原文|原稿")
        self.assertEqual(requests["O001"]["词组"], [["原文", "原文", "原稿"]])
        self.assertEqual(requests["M001"]["词组"], [])
        self.assertNotIn("隐私", str(requests))
        with self.assertRaises(ValueError):
            pe.cases_for(rows, "M001 甲|甲|丙")

    def test_same_utterance_can_already_contain_the_term(self):
        row = Row(date.today(), "圆点和原点", "圆点和原点", "manual", "原点和原点")
        words = [["圆点", "圆点", "原点"]]
        self.assertEqual(pe.verify(row, words, "圆点", "原点"), "方向相符")
        self.assertEqual(pe.verify(row, words, "原点", "圆点"), "方向相反")
        self.assertEqual(pe.verify(row, words, "词典", "原点"), "引文不符")

    def test_restoring_raw_does_not_imply_asr_missed_the_word(self):
        row = Row(date.today(), "原点", "圆点", "observed", "原点")
        self.assertEqual(
            pe.verify(row, [["原点", "圆点", "原点"]], "圆点", "原点"), "原始已足量"
        )

    def test_no_nomination_still_needs_a_classification(self):
        self.assertTrue(pe.valid(pe.from_flat([["格式", "去掉句号", "", "", "", ""]])))
        self.assertFalse(pe.valid(pe.from_flat([])))
        self.assertEqual(pe.key("Alpha-API"), pe.key("alpha API"))
