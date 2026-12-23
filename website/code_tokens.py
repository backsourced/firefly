"""Splits Firefly code into comments, strings, numbers, words and the rest (used by build.py and play.py)."""
import re
TOK=re.compile(r'(?P<c>//[^\n]*|/\*.*?\*/)|(?P<s>r#".*?"#|r"[^"]*"|"(?:\\.|\{[^{}\n]*\}|[^"\\])*"|\'(?:\\.|[^\'\\])\')|(?P<n>\b\d[\w]*(?:\.\d+)?(?:e-?\d+)?)|(?P<w>[A-Za-z_]\w*)|(?P<o>.)',re.S)
