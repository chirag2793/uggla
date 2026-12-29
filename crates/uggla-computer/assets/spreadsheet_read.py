import sys, json, csv
a = json.loads(sys.argv[1])
path, sheet = a["path"], a.get("sheet")
max_rows = max(1, min(int(a.get("max_rows") or 50), 200))
MAX_COLS = 30
def show(v):
    return "" if v is None else str(v).replace("\t", " ").replace("\n", " ")
if path.lower().endswith((".csv", ".tsv")):
    delim = "\t" if path.lower().endswith(".tsv") else ","
    with open(path, newline="", encoding="utf-8", errors="replace") as f:
        rows = list(csv.reader(f, delimiter=delim))
    print(f"{path}: {len(rows)} rows")
    for r in rows[:max_rows]:
        print("\t".join(show(c) for c in r[:MAX_COLS]))
else:
    from openpyxl import load_workbook
    wb = load_workbook(path, read_only=True, data_only=True)
    print("sheets: " + ", ".join(wb.sheetnames))
    ws = wb[sheet] if sheet else wb[wb.sheetnames[0]]
    print(f"sheet {ws.title}: {ws.max_row} rows x {ws.max_column} columns (showing up to {max_rows})")
    for i, r in enumerate(ws.iter_rows(values_only=True)):
        if i >= max_rows:
            break
        print("\t".join(show(c) for c in r[:MAX_COLS]))
