#!/usr/bin/env python3
"""The files the made-up agents send in the page (webbus.rs): a 3D model and a PDF report, made here (no binaries
kept in the repository). Out: the folder given."""
import math
import struct
import sys
import zlib

out = sys.argv[1]


def stl(path):
    """a hero prop: a torus around a sphere, as a binary STL (Z up, as printers have it)"""
    tris = []

    def quad(a, b, c, d):
        tris.extend([(a, b, c), (a, c, d)])

    R, r, n, m = 30.0, 9.0, 64, 24
    for i in range(n):
        for j in range(m):
            def p(i, j):
                u, v = 2 * math.pi * i / n, 2 * math.pi * j / m
                return ((R + r * math.cos(v)) * math.cos(u), (R + r * math.cos(v)) * math.sin(u), r * math.sin(v))
            quad(p(i, j), p(i + 1, j), p(i + 1, j + 1), p(i, j + 1))
    S, k = 16.0, 24
    for i in range(k):
        for j in range(k):
            def q(i, j):
                th, ph = math.pi * i / k, 2 * math.pi * j / k
                return (S * math.sin(th) * math.cos(ph), S * math.sin(th) * math.sin(ph), S * math.cos(th))
            quad(q(i, j), q(i + 1, j), q(i + 1, j + 1), q(i, j + 1))
    with open(path, "wb") as f:
        f.write(b"hero prop - agentbus demo".ljust(80, b" "))
        f.write(struct.pack("<I", len(tris)))
        for a, b, c in tris:
            ux, uy, uz = (b[0] - a[0], b[1] - a[1], b[2] - a[2])
            vx, vy, vz = (c[0] - a[0], c[1] - a[1], c[2] - a[2])
            nx, ny, nz = (uy * vz - uz * vy, uz * vx - ux * vz, ux * vy - uy * vx)
            l = math.sqrt(nx * nx + ny * ny + nz * nz) or 1
            f.write(struct.pack("<12fH", nx / l, ny / l, nz / l, *a, *b, *c, 0))


def pdf(path):
    """a one-page backup report: a heading, a few lines, a table"""
    rows = [("Snapshot", "Size", "Files", "Checked"), ("daily 2026-12-21", "41.2 GB", "1,204,331", "OK"),
            ("daily 2026-12-20", "40.9 GB", "1,203,980", "OK"), ("monthly 2026-12", "1.12 TB", "9,881,204", "OK"),
            ("restore test", "200 files", "200", "OK")]
    ops = ["BT /F2 22 Tf 56 770 Td (Nightly backup report) Tj ET",
           "BT /F1 11 Tf 56 744 Td (node4 - 1.2 TB verified, 0 errors - kept: 30 daily, 12 monthly) Tj ET",
           "0.95 0.68 0.39 rg 56 700 484 22 re f"]
    y = 706
    for i, row in enumerate(rows):
        font = "/F2" if i == 0 else "/F1"
        for x, cell in zip((64, 230, 330, 450), row):
            ops.append(f"BT {font} 11 Tf {x} {y} Td ({cell}) Tj ET")
        y -= 26
        ops.append(f"0.7 g 56 {y + 18} 484 0.6 re f 0 g")
    ops.append("BT /F1 10 Tf 56 520 Td (Made up for the agentbus demo: no real machine or backup.) Tj ET")
    content = zlib.compress("\n".join(ops).encode())
    objs = [b"<< /Type /Catalog /Pages 2 0 R >>",
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 5 0 R /F2 6 0 R >> >> /Contents 4 0 R >>",
            b"<< /Length %d /Filter /FlateDecode >>\nstream\n" % len(content) + content + b"\nendstream",
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>"]
    data = b"%PDF-1.4\n"
    offs = []
    for i, o in enumerate(objs, 1):
        offs.append(len(data))
        data += b"%d 0 obj\n" % i + o + b"\nendobj\n"
    xref = len(data)
    data += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objs) + 1) + b"".join(b"%010d 00000 n \n" % o for o in offs)
    data += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(objs) + 1, xref)
    open(path, "wb").write(data)


stl(f"{out}/hero-prop.stl")
pdf(f"{out}/backup-report.pdf")
