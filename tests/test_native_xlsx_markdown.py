"""Exercise Markdown workbook compatibility through installed-layout executables."""
import json
import os
import shutil
import subprocess
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path

import pytest

TABLE = """## Watchlist

| Ticker | Margin | Note |
| --- | ---: | --- |
| 002594 | 9.5% | A/B |
"""
PROSE = """## Summary

- Prepared for committee review.
- 002594 was checked.
- =SUM(1,2)
"""
NS = {"s": "http://schemas.openxmlformats.org/spreadsheetml/2006/main"}


@pytest.fixture
def installation(tmp_path):
    keys = ("ARIA_NATIVE_BINARY", "ARIA_GO_RUNTIME_BINARY")
    if not all(os.environ.get(k) for k in keys):
        pytest.skip("Build aria-native and aria-runtime to exercise the installed-layout tools")
    suffix = ".exe" if os.name == "nt" else ""
    install, workspace, home, empty = [tmp_path / part for part in ("installed Aria", "workspace", "home", "no helpers")]
    for folder in (install, workspace, home, empty):
        folder.mkdir()
    native_dir = install / "_internal"
    native_dir.mkdir()
    launcher = native_dir / ("aria-native" + suffix)
    runtime = install / ("aria-runtime" + suffix)
    for key, output in zip(keys, (launcher, runtime)):
        shutil.copy2(Path(os.environ[key]).resolve(strict=True), output)
    (workspace / "watchlist.md").write_text(TABLE, encoding="utf-8")
    (tmp_path / "outside.md").write_text(TABLE, encoding="utf-8")
    env = dict(os.environ, PATH=str(empty), HOME=str(home), USERPROFILE=str(home),
               ARIA_HOME=str(home / ".aria"), ARIA_OFFLINE="1", NO_PROXY="127.0.0.1,localhost")
    for key in (*keys, "ARIA_QUANT_BINARY", "ARIA_RUNTIME", "ARIA_HOST_MODEL_POLICY", "ARIA_OWNER_SCOPE"):
        env.pop(key, None)
    return launcher, runtime, workspace, env


def call_stdio(command, workspace, env, tool, args):
    requests = [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize",
         "params": {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "xlsx-fixture", "version": "1"}}},
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": tool, "arguments": args}},
    ]
    result = subprocess.run(
        [str(arg) for arg in command], cwd=workspace, env=env,
        input="".join(json.dumps(request) + "\n" for request in requests),
        capture_output=True, text=True, encoding="utf-8", timeout=20,
    )
    assert result.returncode == 0, (result.stdout, result.stderr)
    replies = {item.get("id"): item for item in map(json.loads, result.stdout.splitlines())}
    assert replies[1]["result"]["protocolVersion"]
    return replies[2]


def workbook(path):
    with zipfile.ZipFile(path) as file:
        assert file.testzip() is None
        names = [s.attrib["name"] for s in ET.fromstring(file.read("xl/workbook.xml")).findall(".//s:sheet", NS)]
        shared = []
        if "xl/sharedStrings.xml" in file.namelist():
            shared = ["".join(t.text or "" for t in item.findall(".//s:t", NS))
                      for item in ET.fromstring(file.read("xl/sharedStrings.xml")).findall("s:si", NS)]
        styles = ET.fromstring(file.read("xl/styles.xml"))
        xfs = styles.findall("s:cellXfs/s:xf", NS)
        formats = {x.attrib["numFmtId"]: x.attrib["formatCode"] for x in styles.findall("s:numFmts/s:numFmt", NS)}
        sheets = []
        for idx in range(1, len(names) + 1):
            cells = {}
            for cell in ET.fromstring(file.read(f"xl/worksheets/sheet{idx}.xml")).findall(".//s:c", NS):
                typ = cell.get("t", "n")
                val = cell.findtext("s:v", namespaces=NS)
                if typ == "s":
                    val, typ = shared[int(val)], "text"
                elif typ == "inlineStr":
                    val, typ = cell.findtext("s:is/s:t", namespaces=NS), "text"
                elif typ == "n" and val is not None:
                    val = float(val)
                xfid = int(cell.get("s", "0"))
                fmt = xfs[xfid].get("numFmtId", "0") if xfid < len(xfs) else "0"
                cells[cell.attrib["r"]] = (typ, val, formats.get(fmt, fmt))
            sheets.append(cells)
        return names, sheets


def export_args(kind):
    args = {"title": "Markdown cutover check", "provenance": {"source": "Synthetic evidence", "as_of": "2026-09-30"}}
    if kind == "path":
        args["markdown_path"] = "watchlist.md"
    else:
        args["markdown"] = PROSE if kind == "prose" else TABLE
    return args


def check_workbook(path, kind, audit_metadata=True):
    names, sheets = workbook(path)
    assert names == ["Summary" if kind == "prose" else "Watchlist"] + (["Audit_Provenance"] if audit_metadata else [])
    if kind == "prose":
        assert sheets[0]["B2"][:2] == ("text", "Prepared for committee review.")
        assert sheets[0]["B3"][:2] == ("text", "002594 was checked.")
        assert sheets[0]["B4"][:2] == ("text", "=SUM(1,2)")
    else:
        assert sheets[0]["A2"][:2] == ("text", "002594")
        assert sheets[0]["B2"] == ("n", 0.095, "0.00%")
        assert sheets[0]["C2"][:2] == ("text", "A/B")
    if not audit_metadata:
        return
    audit = {sheets[1][cell.replace("B", "A", 1)][1]: value
             for cell, (_, value, _) in sheets[1].items() if cell.startswith("B")}
    assert audit["Data Source"] == "Synthetic evidence"
    assert audit["As-Of / Period"] == "2026-09-30"


@pytest.mark.parametrize("kind", ["inline", "path", "prose"])
def test_installed_official_report_mcp_preserves_markdown_workbook(installation, kind):
    _, runtime, workspace, env = installation
    args = dict(export_args(kind), output_path="report.xlsx")
    reply = call_stdio([runtime, "mcp"], workspace, env, "aria.report.xlsx", args)
    assert not reply.get("error") and not reply["result"]["isError"], reply
    path = workspace / "report.xlsx"
    check_workbook(path, kind)
    original = path.read_bytes()
    repeated = call_stdio([runtime, "mcp"], workspace, env, "aria.report.xlsx", args)
    assert repeated["result"]["isError"], repeated
    assert path.read_bytes() == original


@pytest.mark.parametrize("kind", ["inline", "path", "prose"])
def test_installed_rust_mcp_preserves_markdown_with_existing_write_gate(installation, kind):
    launcher, _, workspace, env = installation
    args = dict(export_args(kind), path="report.xlsx")
    denied = call_stdio([launcher, "mcp-serve"], workspace, env, "export_xlsx", args)
    assert denied.get("error") or denied["result"]["isError"]
    assert not (workspace / "report.xlsx").exists()
    outside = dict(args, markdown="", markdown_path=str(workspace.parent / "outside.md"))
    rejected = call_stdio([launcher, "mcp-serve", "--allow-write"], workspace, env, "export_xlsx", outside)
    assert rejected.get("error") or rejected["result"]["isError"]
    assert "outside" in json.dumps(rejected).lower()
    assert not (workspace / "report.xlsx").exists()
    reply = call_stdio([launcher, "mcp-serve", "--allow-write"], workspace, env, "export_xlsx", args)
    assert not reply.get("error") and not reply["result"]["isError"], reply
    check_workbook(workspace / "report.xlsx", kind)


@pytest.mark.parametrize("kind", ["path", "prose"])
def test_installed_native_cli_exports_markdown(installation, kind):
    launcher, _, workspace, env = installation
    if kind == "prose":
        (workspace / "watchlist.md").write_text(PROSE, encoding="utf-8")
    run = subprocess.run(
        [str(launcher), "export", "watchlist.md", "from-cli.xlsx"],
        cwd=workspace, env=env, capture_output=True, text=True, encoding="utf-8", timeout=20,
    )
    assert run.returncode == 0 and json.loads(run.stdout)["ok"], (run.stdout, run.stderr)
    check_workbook(workspace / "from-cli.xlsx", kind, audit_metadata=False)


def test_native_markdown_input_bound_and_gfm_cells(installation):
    launcher, _, workspace, env = installation
    large = workspace / "large.md"
    large.write_bytes(b"x" * ((1 << 20) + 1))
    run = subprocess.run(
        [str(launcher), "export", str(large), "too-large.xlsx"],
        cwd=workspace, env=env, capture_output=True, text=True, encoding="utf-8", timeout=20,
    )
    assert run.returncode != 0 and "1 MiB" in run.stderr
    assert not (workspace / "too-large.xlsx").exists()

    md = TABLE.replace("A/B", r"A\|B")
    args = {"markdown": md, "path": "escaped.xlsx"}
    reply = call_stdio([launcher, "mcp-serve", "--allow-write"], workspace, env, "export_xlsx", args)
    assert not reply.get("error") and not reply["result"]["isError"], reply
    _, sheets = workbook(workspace / "escaped.xlsx")
    assert sheets[0]["C2"][:2] == ("text", "A|B")

def test_installed_official_structured_workbook_preserves_public_contract(installation):
    _, runtime, workspace, env = installation
    env["ARIA_OWNER_SCOPE"] = "tenant/test-workspace"
    args = {
        "title": "Committee packet",
        "output_path": "structured.xlsx",
        "owner_scope": "forged-scope",
        "sheets": [
            {"name": "Inputs", "columns": ["Label", {"header": "Value", "width": 21, "format": "usd"}],
             "rows": [["002594", 1024.25], ["Total assets", {"formula": "=SUM(B2:B2)", "value": 1024.25}],
                      [{"value": "Review", "role": "warning"}, {"value": -3, "bold": True}]]},
            {"name": "Summary", "headers": ["Metric", "Source"], "freeze_header": False,
             "rows": [["NAV", {"formula": "=Inputs!B3", "value": 1024.25, "format": "usd"}],
                      ["Approved", True], ["Review Date", "2026-09-30"]]},
        ],
        "provenance": {"source": "=literal()", "period": "2026-Q3", "owner_id": "Desk A"},
        "markdown_path": str(workspace.parent / "outside.md"),
    }
    reply = call_stdio([runtime, "mcp"], workspace, env, "aria.report.xlsx", args)
    assert not reply.get("error") and not reply["result"]["isError"], reply
    result = json.loads(reply["result"]["content"][0]["text"])
    path = workspace / "structured.xlsx"
    assert (result["sheet_count"], result["formula_count"], result["bytes"]) == (3, 2, path.stat().st_size)
    names, data = workbook(path)
    assert names == ["Inputs", "Summary", "Audit_Provenance"]
    assert data[0]["A2"][:2] == ("text", "002594")
    assert data[1]["B3"][:2] == ("b", "1")
    assert data[1]["B4"] == ("text", "2026-09-30", "yyyy-mm-dd")
    assert "$" in data[0]["B2"][2]
    audit = {data[2]["A" + cell[1:]][1]: v for cell, (_, v, _) in data[2].items() if cell.startswith("B")}
    assert audit["Shipper / Tenant Scope"] == "tenant/test-workspace"
    assert audit["Data Source"] == "=literal()"
    assert audit["As-Of / Period"] == "2026-Q3"
    assert "forged-scope" not in audit.values()

    with zipfile.ZipFile(path) as file:
        one, two = (ET.fromstring(file.read(f"xl/worksheets/sheet{i}.xml")) for i in (1, 2))
        styles = ET.fromstring(file.read("xl/styles.xml"))
        xfs = styles.findall("s:cellXfs/s:xf", NS)
        fonts = styles.findall("s:fonts/s:font", NS)

        def cell(sheet, ref):
            return sheet.find(f".//s:c[@r='{ref}']", NS)

        def font(sheet, ref):
            return fonts[int(xfs[int(cell(sheet, ref).get("s"))].get("fontId"))]

        assert cell(one, "B3").findtext("s:f", namespaces=NS) == "SUM(B2:B2)"
        assert cell(two, "B2").findtext("s:f", namespaces=NS) == "Inputs!B3"
        assert data[0]["B3"][1] == data[1]["B2"][1] == 1024.25
        assert font(one, "B2").find("s:color", NS).get("rgb") == "FF0000FF"
        assert font(two, "B2").find("s:color", NS).get("rgb") == "FF008000"
        assert font(one, "A4").find("s:color", NS).get("rgb") == "FFB91C1C"
        assert font(one, "A3").find("s:b", NS) is not None
        assert font(one, "B4").find("s:b", NS) is not None
        assert one.find(".//s:pane", NS).get("state") == "frozen"
        assert two.find(".//s:pane", NS) is None
        assert one.find("s:autoFilter", NS).get("ref") == "A1:B4"
        assert float(one.find("s:cols/s:col[@min='2']", NS).get("width")) == 21


@pytest.mark.parametrize("args, expected", [
    ({"sheets": [{"rows": [["=#REF!"]]}]}, "#REF!"),
    ({"sheets": [{"rows": ["not-a-row"]}]}, "must be an array"),
    ({"markdown_path": "../outside.md"}, "paths must be inside"),
    ({"markdown": TABLE, "output_path": "../outside.xlsx"}, "paths must be inside"),
])
def test_installed_official_xlsx_denies_invalid_input_without_workbook(installation, args, expected):
    _, runtime, workspace, env = installation
    reply = call_stdio([runtime, "mcp"], workspace, env, "aria.report.xlsx", {"output_path": "rejected.xlsx", **args})
    assert reply["result"]["isError"] and expected in json.dumps(reply), reply
    assert not (workspace / "rejected.xlsx").exists()
    assert not (workspace.parent / "outside.xlsx").exists()


def test_installed_official_xlsx_fails_closed_without_matching_worker(installation):
    launcher, runtime, workspace, env = installation
    env["ARIA_NATIVE_BINARY"] = str(launcher.with_name("missing-worker"))
    args = {"markdown": TABLE, "output_path": "no-fallback.xlsx"}
    reply = call_stdio([runtime, "mcp"], workspace, env, "aria.report.xlsx", args)
    diagnostic = json.dumps(reply)
    assert reply["result"]["isError"] and "same release" in diagnostic, reply
    assert "unset ARIA_NATIVE_BINARY" in diagnostic
    assert not (workspace / "no-fallback.xlsx").exists()


def test_xlsx_worker_accepts_data_only(installation):
    launcher, _, workspace, env = installation
    result = subprocess.run(
        [str(launcher), "--host-xlsx-v1"], cwd=workspace, env=env,
        input=json.dumps({"owner_scope": "", "workbook": {"markdown_path": "watchlist.md"}}),
        capture_output=True, text=True, encoding="utf-8", timeout=20,
    )
    assert result.returncode != 0 and not result.stdout
    assert "not paths" in result.stderr

def test_installed_official_xlsx_points_to_correct_binary_if_worker_cannot_start(installation):
    launcher, runtime, workspace, env = installation
    launcher.write_bytes(b"not a native executable")
    env["ARIA_NATIVE_BINARY"] = str(launcher)
    path = workspace / "wrong-binary.xlsx"
    reply = call_stdio([runtime, "mcp"], workspace, env, "aria.report.xlsx",
                       {"markdown": TABLE, "output_path": path.name})
    diagnostic = json.dumps(reply)
    assert reply["result"]["isError"] and "OS and architecture" in diagnostic, reply
    assert "same release" in diagnostic and "unset ARIA_NATIVE_BINARY" in diagnostic
    assert not path.exists()


def test_installed_official_xlsx_distinguishes_workbook_errors_from_install_errors(installation):
    _, runtime, workspace, env = installation
    path = workspace / "invalid.xlsx"
    reply = call_stdio([runtime, "mcp"], workspace, env, "aria.report.xlsx",
                       {"sheets": [{"rows": [["=#REF!"]]}], "output_path": path.name})
    diagnostic = json.dumps(reply)
    assert reply["result"]["isError"] and "Excel error literal #REF!" in diagnostic, reply
    assert "same release" not in diagnostic
    assert not path.exists()
