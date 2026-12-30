import sys, re
from html.parser import HTMLParser
class P(HTMLParser):
    skip = 0
    def __init__(self):
        super().__init__(); self.out = []
    def handle_starttag(self, tag, attrs):
        if tag in ("script", "style", "noscript"): self.skip += 1
        if tag in ("p", "br", "div", "li", "tr", "h1", "h2", "h3", "h4"): self.out.append("\n")
    def handle_endtag(self, tag):
        if tag in ("script", "style", "noscript") and self.skip: self.skip -= 1
    def handle_data(self, data):
        if not self.skip: self.out.append(data)
raw = sys.stdin.buffer.read().decode("utf-8", "replace")
if "<" in raw[:2000] and re.search(r"<(html|body|head|div|p)[ >]", raw[:5000], re.I):
    p = P(); p.feed(raw); raw = "".join(p.out)
raw = re.sub(r"[ \t]+", " ", raw)
raw = re.sub(r"\n\s*\n+", "\n\n", raw).strip()
print(raw[:LIMIT])
