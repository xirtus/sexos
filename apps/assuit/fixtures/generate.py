"""Build interop fixtures from five published SexOS user guides.

Use the bundled document runtime's Python (python-docx), then convert the DOCX
files to ODT with its bundled LibreOffice. The source guides remain in docs/user.
"""
from pathlib import Path
import re
from docx import Document
from docx.shared import Inches, Pt, RGBColor

ROOT = Path(__file__).resolve().parents[3]
OUT = Path(__file__).resolve().parent
GUIDES = ("assuit", "spreadeagle", "vellum", "loom", "date")

def add_rich(paragraph, text):
    """Keep the guides' inline Markdown emphasis as DOCX character formatting."""
    for part in re.split(r"(\*\*[^*]+\*\*|\*[^*]+\*)", text):
        if not part:
            continue
        if part.startswith("**") and part.endswith("**"):
            paragraph.add_run(part[2:-2]).bold = True
        elif part.startswith("*") and part.endswith("*"):
            paragraph.add_run(part[1:-1]).italic = True
        else:
            paragraph.add_run(part)

for name in GUIDES:
    source = (ROOT / "docs/user/apps" / f"{name}.md").read_text()
    doc = Document()
    section = doc.sections[0]
    section.top_margin = section.bottom_margin = Inches(.75)
    section.left_margin = section.right_margin = Inches(.8)
    normal = doc.styles["Normal"]
    normal.font.name = "Liberation Sans"
    normal.font.size = Pt(10)
    title = doc.styles["Title"]
    title.font.color.rgb = RGBColor(0, 0, 0)
    if title.element.pPr is not None:
        for border in title.element.pPr.xpath("./w:pBdr"):
            title.element.pPr.remove(border)
    code = False
    for raw in source.splitlines():
        line = raw.strip()
        if line.startswith("```"):
            code = not code
            continue
        if not line or line == "---" or line.startswith("!["):
            continue
        line = re.sub(r"!\[([^]]+)\]\([^)]+\)", r"\1", line)
        line = re.sub(r"\[([^]]+)\]\([^)]+\)", r"\1", line)
        line = line.replace("`", "")
        if raw.startswith("# "):
            add_rich(doc.add_paragraph(style="Title"), line[2:])
        elif raw.startswith("## "):
            add_rich(doc.add_heading(level=1), line[3:])
        elif raw.startswith("### "):
            add_rich(doc.add_heading(level=2), line[4:])
        elif raw.lstrip().startswith(("- ", "* ")):
            add_rich(doc.add_paragraph(style="List Bullet"), line[2:])
        elif code:
            add_rich(doc.add_paragraph(style="Intense Quote"), line)
        else:
            add_rich(doc.add_paragraph(), line.lstrip("> "))
    doc.core_properties.title = f"SexOS {name.title()} guide"
    doc.core_properties.author = "SexOS documentation"
    doc.save(OUT / f"{name}.docx")
