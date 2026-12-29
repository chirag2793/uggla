import sys, json, copy, datetime
from docx import Document
from docx.oxml.ns import qn
from lxml import etree
a = json.loads(sys.argv[1])
path, old, new = a["path"], a["old_text"], a["new_text"]
author = (a.get("author") or "Uggla bot")[:60]
doc = Document(path)
def paragraphs():
    for p in doc.paragraphs:
        yield p
    for t in doc.tables:
        for row in t.rows:
            for cell in row.cells:
                for p in cell.paragraphs:
                    yield p
def text_of(p):
    return "".join(r.text for r in p.runs)
hits = [p for p in paragraphs() if old in text_of(p)]
total = sum(text_of(p).count(old) for p in hits)
if total == 0:
    print("error: that text was not found in plain paragraph text (it may span a link, field or text box)"); sys.exit(1)
if total > 1:
    print(f"error: the text occurs {total} times; include more surrounding words so it matches once"); sys.exit(1)
p = hits[0]
runs = list(p.runs)
start = text_of(p).find(old); end = start + len(old)
W = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
XML_SPACE = "{http://www.w3.org/XML/1998/namespace}space"
now = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
ids = [int(e.get(qn("w:id"))) for e in doc.element.body.iter() if e.tag in (qn("w:ins"), qn("w:del")) and (e.get(qn("w:id")) or "").isdigit()]
next_id = [max(ids + [1000]) + 1]
def tracked(tag, child):
    el = etree.Element(qn(tag))
    el.set(qn("w:id"), str(next_id[0])); next_id[0] += 1
    el.set(qn("w:author"), author); el.set(qn("w:date"), now)
    el.append(child)
    return el
def piece(src, text, deleted=False):
    r = copy.deepcopy(src._r)
    for c in list(r):
        if c.tag != qn("w:rPr"):
            r.remove(c)
    t = etree.SubElement(r, qn("w:delText" if deleted else "w:t"))
    t.text = text; t.set(XML_SPACE, "preserve")
    return r
offset = 0; first_src = None; last_del = None
for run in runs:
    text = run.text; lo, hi = offset, offset + len(text); offset = hi
    if hi <= start or lo >= end:
        continue
    if not all(c.tag in (qn("w:rPr"), qn("w:t")) for c in run._r):
        print("error: the text sits in a run with tabs, breaks or pictures; edit it in Word"); sys.exit(1)
    s, e = max(start, lo) - lo, min(end, hi) - lo
    seq = []
    if s > 0:
        seq.append(piece(run, text[:s]))
    gone = tracked("w:del", piece(run, text[s:e], deleted=True))
    seq.append(gone); last_del = gone
    if e < len(text):
        seq.append(piece(run, text[e:]))
    if first_src is None:
        first_src = run
    parent = run._r.getparent(); idx = parent.index(run._r)
    parent.remove(run._r)
    for k, el in enumerate(seq):
        parent.insert(idx + k, el)
if new:
    last_del.addnext(tracked("w:ins", piece(first_src, new)))
doc.save(path)
print(f"replaced 1 occurrence as a tracked change by {author}; open the document in Word to accept or reject it")
