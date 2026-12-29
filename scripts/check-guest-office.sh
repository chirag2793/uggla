#!/usr/bin/env bash
# Proves a guest image can make and edit Office documents: writes a .docx, .xlsx and .pptx,
# edits each in place keeping what was already there, reads them back, converts one to PDF with
# LibreOffice, and reads the PDF text.
#
# It also runs the bot's own spreadsheet and tracked-change scripts
# (crates/uggla-computer/assets/), so what the tools do is checked on the image they run on.
#
# Usage: scripts/check-guest-office.sh IMAGE   (the image's entrypoint is bypassed)
set -euo pipefail

image="${1:?usage: check-guest-office.sh IMAGE}"
runtime="${CONTAINER_RUNTIME:-docker}"

assets="$(cd "$(dirname "$0")/.." && pwd)/crates/uggla-computer/assets"
# Passed in as text, not mounted, so it works whichever way the container runtime sees the disk.
sheet_py="$(base64 -w0 "$assets/spreadsheet_read.py")"
docx_py="$(base64 -w0 "$assets/docx_tracked_edit.py")"

"$runtime" run --rm --entrypoint /bin/sh -e HOME=/tmp \
  -e SHEET_PY="$sheet_py" -e DOCX_PY="$docx_py" "$image" -c '
set -eu
cd /tmp
python3 - <<"PY"
from docx import Document
from openpyxl import Workbook, load_workbook
from pptx import Presentation

doc = Document()
doc.add_heading("Quarterly report", 1)
doc.add_paragraph("Revenue grew.")
doc.save("report.docx")
doc = Document("report.docx")
doc.add_paragraph("Edited by the bot.")
doc.save("report.docx")
texts = [p.text for p in Document("report.docx").paragraphs]
assert texts == ["Quarterly report", "Revenue grew.", "Edited by the bot."], texts

wb = Workbook()
ws = wb.active
ws.append(["item", "cost"]); ws.append(["a", 2]); ws.append(["b", 3])
ws["D1"] = "=SUM(B2:B3)"
wb.save("budget.xlsx")
wb = load_workbook("budget.xlsx")
wb.active["B2"] = 10
wb.save("budget.xlsx")
ws = load_workbook("budget.xlsx").active
assert ws["B2"].value == 10 and ws["D1"].value == "=SUM(B2:B3)", "formula must survive an edit"

prs = Presentation()
slide = prs.slides.add_slide(prs.slide_layouts[1])
slide.shapes.title.text = "Plan"
prs.save("deck.pptx")
prs = Presentation("deck.pptx")
prs.slides.add_slide(prs.slide_layouts[0]).shapes.title.text = "Next"
prs.save("deck.pptx")
assert [s.shapes.title.text for s in Presentation("deck.pptx").slides] == ["Plan", "Next"]
print("python office libraries ok")
PY
# The spreadsheet reader and tracked-change editor of the bot, exactly as the tools run them.
echo "$SHEET_PY" | base64 -d > /tmp/spreadsheet_read.py
echo "$DOCX_PY" | base64 -d > /tmp/docx_tracked_edit.py
python3 /tmp/spreadsheet_read.py "{\"path\": \"budget.xlsx\"}" | grep -q "^a.10"
python3 /tmp/docx_tracked_edit.py "{\"path\": \"report.docx\", \"old_text\": \"Revenue grew.\", \"new_text\": \"Revenue fell.\", \"author\": \"Bot\"}" | grep -q "tracked change"
python3 - <<"PY"
from docx import Document
from docx.oxml.ns import qn
body = Document("report.docx").element.body
assert len(list(body.iter(qn("w:ins")))) == 1 and len(list(body.iter(qn("w:del")))) == 1
print("tracked change ok")
PY
soffice --headless --convert-to pdf --outdir /tmp /tmp/report.docx >/dev/null 2>&1
pdftotext /tmp/report.pdf - | grep -q "Edited by the bot"
python3 -c "from pypdf import PdfReader; assert \"Quarterly report\" in PdfReader(\"/tmp/report.pdf\").pages[0].extract_text()"
echo "libreoffice pdf export ok"
'
echo "guest office toolchain OK: $image"
