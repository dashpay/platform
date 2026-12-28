#!/usr/bin/env python3
"""Compare the input names SwiftExampleApp's queries read with their forms'.

A query's form declares its inputs by name and the query reads them by name, in
two places of `QueryDetailView`. A name that differs is sent empty without any
error of the app.
"""

from pathlib import Path
import re
import unittest

VIEW = (
    Path(__file__).resolve().parents[1]
    / "SwiftExampleApp/SwiftExampleApp/Views/QueryDetailView.swift"
)
FORM = "static func inputFields("


def cases_of(function):
    """The text before the first `case "..."`, and each case's queries
    (`case "a", "b":` names two) with its text."""
    parts = function.split("\n    }\n")[0].split('\n        case "')
    return parts[0], [
        (re.findall(r'"(\w+)"', '"' + part.split('":')[0] + '"'), part) for part in parts[1:]
    ]


def names_read(text):
    names = set(re.findall(r'(?:[iI]nputs\[|\(inputs, |number\()"(\w+)"', text))
    if "moderationLimit(inputs)" in text:
        names.add("limit")
    return names


def read_by_query(source):
    """What a function reads before its first case counts for all its cases."""
    read = {}
    for function in source.split(FORM)[0].split("\n    private func perform")[1:]:
        before, cases = cases_of(function)
        for queries, text in cases:
            for query in queries:
                read[query] = names_read(before) | names_read(text)
    return read


def declared_by_query(source):
    return {
        query: set(re.findall(r'\bname:\s*"(\w+)"', text))
        for queries, text in cases_of(source.split(FORM)[1])[1]
        for query in queries
    }


class QueryInputNamesTests(unittest.TestCase):
    def test_should_read_every_input_by_the_name_its_form_declares(self):
        source = VIEW.read_text(encoding="utf-8")
        read, declared = read_by_query(source), declared_by_query(source)
        self.assertGreater(len(read), 50, "the queries were not found")
        self.assertEqual(
            set(read), set(declared), "a query has a form and is not read, or the other way round"
        )
        differ = {q: (read[q], declared[q]) for q in read if read[q] != declared[q]}
        self.assertEqual(differ, {}, "read names, declared names")


if __name__ == "__main__":
    unittest.main()
