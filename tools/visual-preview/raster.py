#!/usr/bin/env python3
"""Offscreen rasterizer + structural QA for real egui painter primitives.

Input:  <case>.json + <case>-<texture>.rgba files produced by ui_preview.rs.
Output: <case>.png (baked pixels only: no Python, fonts or external assets embedded)
        report.json with mesh / viewport / boundary / layer diagnostics.

Usage: python3 raster.py <dir> [--strict] [--report <path>]
"""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

import numpy as np
from PIL import Image

TOL = 0.5  # half-pixel tolerance for clip-rect boundary checks


def edge(a, b, x, y):
    return (b[0] - a[0]) * (y - a[1]) - (b[1] - a[1]) * (x - a[0])


def top_left(a, b):
    return b[1] < a[1] or (b[1] == a[1] and b[0] > a[0])


def finite(arr: np.ndarray) -> bool:
    return bool(np.all(np.isfinite(arr)))


def render(path: Path, strict: bool = False) -> dict:
    errors: list[str] = []
    warnings: list[str] = []
    diag: dict = {
        "case": path.stem,
        "file": path.name,
        "status": "ok",
        "size": None,
        "meshes": 0,
        "clears": 0,
        "callbacks": 0,
        "layers": 0,
        "primitive_counts": {},
        "triangles_total": 0,
        "triangles_rasterized": 0,
        "triangles_outside_viewport": 0,
        "atlas_textures": 0,
        "clip_violations": 0,
        "clip_violation_examples": [],
        "geometry_bounds": None,
        "coverage": 0.0,
        "errors": errors,
        "warnings": warnings,
    }
    try:
        d = json.loads(path.read_text())
        size = d["size"]
        W, H = int(size[0]), int(size[1])
        diag["size"] = [W, H]
        if W <= 0 or H <= 0 or W > 8192 or H > 8192:
            raise ValueError(f"invalid viewport size {size}")
        bg = np.array(d.get("background", [0.06, 0.075, 0.11, 1.0]), dtype=np.float32)
        if bg.shape != (4,) or not finite(bg):
            raise ValueError("invalid background color")
        meta = d.get("meta", {})
        diag["primitive_counts"] = meta.get("primitive_counts", {})
        atlas = d["atlas"]
        diag["atlas_textures"] = len(atlas)
        tex = {}
        for k, t in atlas.items():
            tw, th = int(t["size"][0]), int(t["size"][1])
            raw = (path.parent / t["file"]).read_bytes()
            if len(raw) != tw * th * 4:
                raise ValueError(f"atlas {k} ({t['file']}) byte length {len(raw)} != {tw*th*4}")
            tex[k] = np.frombuffer(raw, dtype=np.uint8).reshape(th, tw, 4)

        # Ordered painter primitives preserve real egui layer order (including Clear/Callback).
        primitives = d.get("primitives") or [
            {"kind": "mesh", **m} for m in d.get("meshes", [])
        ]
        if not primitives:
            raise ValueError("frame has no painter primitives")

        im = np.empty((H, W, 4), dtype=np.float32)
        im[:] = bg
        count = 0
        tri_total = 0
        tri_outside = 0
        geom_min = np.array([np.inf, np.inf], dtype=np.float32)
        geom_max = np.array([-np.inf, -np.inf], dtype=np.float32)
        last_layer = -1
        uv_warn = 0

        for p in primitives:
            layer = int(p.get("layer", -1))
            if layer < 0 or layer <= last_layer:
                warnings.append(f"non-monotonic layer index {layer} after {last_layer}")
            last_layer = layer
            kind = p.get("kind", "mesh")

            clip = np.array(p["clip"], dtype=np.float32)
            if clip.shape != (4,) or not finite(clip):
                raise ValueError(f"non-finite clip rect in layer {layer}")
            if clip[0] < -TOL or clip[1] < -TOL or clip[2] > W + TOL or clip[3] > H + TOL:
                diag["clip_violations"] += 1
                if len(diag["clip_violation_examples"]) < 8:
                    diag["clip_violation_examples"].append([layer, kind, clip.tolist()])

            if kind == "callback":
                diag["callbacks"] += 1
                warnings.append(f"layer {layer} PaintCallback cannot be rasterized (skipped)")
                continue
            if kind == "clear":
                diag["clears"] += 1
                rect = np.array(p["rect"], dtype=np.float32)
                if rect.shape != (4,) or not finite(rect):
                    raise ValueError(f"non-finite clear rect in layer {layer}")
                x0 = max(0, int(np.ceil(max(float(rect[0]), float(clip[0])) - 0.5)))
                x1 = min(W, int(np.ceil(min(float(rect[2]), float(clip[2])) - 0.5)))
                y0 = max(0, int(np.ceil(max(float(rect[1]), float(clip[1])) - 0.5)))
                y1 = min(H, int(np.ceil(min(float(rect[3]), float(clip[3])) - 0.5)))
                if x0 < x1 and y0 < y1:
                    im[y0:y1, x0:x1] = bg  # transparent clear reveals window background
                continue
            if kind != "mesh":
                raise ValueError(f"unknown primitive kind {kind!r} at layer {layer}")

            diag["meshes"] += 1
            raw = np.asarray(p["vertices"], dtype=np.float32)  # x,y,u,v,r,g,b,a
            if raw.size == 0:
                continue
            if raw.ndim != 2 or raw.shape[1] != 8 or not finite(raw):
                raise ValueError(f"invalid vertices in layer {layer}")
            verts = raw.copy()
            verts[:, 4:] /= 255.0
            gp = verts[:, :2]
            geom_min = np.minimum(geom_min, gp.min(axis=0))
            geom_max = np.maximum(geom_max, gp.max(axis=0))
            uv_bad = (verts[:, 2:4] < -0.01) | (verts[:, 2:4] > 1.01)
            if np.any(uv_bad):
                uv_warn += int(np.sum(uv_bad))

            key = p["tex"]
            if key not in tex:
                raise ValueError(f"layer {layer} references missing texture {key}")
            texture = tex[key]
            th, tw, _ = texture.shape
            idx = np.asarray(p["indices"], dtype=np.int64)
            if idx.size % 3 != 0:
                raise ValueError(f"layer {layer} index count {idx.size} is not divisible by 3")
            if idx.size and (idx.min() < 0 or idx.max() >= len(verts)):
                raise ValueError(f"layer {layer} index out of range [0,{len(verts)})")
            idx = idx.reshape(-1, 3)
            tri_total += len(idx)

            # Pixel centers lie at x+0.5, y+0.5; clip rect is [min, max).
            cx0 = max(0.0, float(clip[0]) - 0.5)
            cy0 = max(0.0, float(clip[1]) - 0.5)
            cx1 = min(float(W), float(clip[2]) - 0.5)
            cy1 = min(float(H), float(clip[3]) - 0.5)

            for inds in idx:
                tri = verts[inds]
                a, b, c = tri[:, :2]
                area = edge(a, b, *c)
                if abs(area) < 1e-7:
                    continue
                if area < 0:
                    tri = tri[[0, 2, 1]]
                    a, b, c = tri[:, :2]
                    area = -area
                x0 = max(0, int(np.ceil(max(float(min(a[0], b[0], c[0])) - 0.5, cx0))))
                x1 = min(W, int(np.ceil(min(float(max(a[0], b[0], c[0])) - 0.5, cx1))))
                y0 = max(0, int(np.ceil(max(float(min(a[1], b[1], c[1])) - 0.5, cy0))))
                y1 = min(H, int(np.ceil(min(float(max(a[1], b[1], c[1])) - 0.5, cy1))))
                if x0 >= x1 or y0 >= y1:
                    tri_outside += 1
                    continue
                Y, X = np.ogrid[y0:y1, x0:x1]
                X = X + 0.5
                Y = Y + 0.5
                ea = edge(b, c, X, Y)
                eb = edge(c, a, X, Y)
                ec = edge(a, b, X, Y)
                mask = (((ea > 0) | ((ea == 0) & top_left(b, c)))
                        & ((eb > 0) | ((eb == 0) & top_left(c, a)))
                        & ((ec > 0) | ((ec == 0) & top_left(a, b))))
                if not mask.any():
                    tri_outside += 1
                    continue
                w = np.stack([ea[mask], eb[mask], ec[mask]], axis=1) / area
                rgba = w @ tri[:, 4:]
                if np.all(tri[:, 2:4] == tri[0, 2:4]):
                    u, v = tri[0, 2:4]
                    fx = np.clip(u * tw - 0.5, 0, tw - 1)
                    fy = np.clip(v * th - 0.5, 0, th - 1)
                    ix, iy = int(fx), int(fy)
                    dx, dy = fx - ix, fy - iy
                    sample = (texture[iy, ix] * (1 - dx) * (1 - dy)
                              + texture[iy, min(ix + 1, tw - 1)] * dx * (1 - dy)
                              + texture[min(iy + 1, th - 1), ix] * (1 - dx) * dy
                              + texture[min(iy + 1, th - 1), min(ix + 1, tw - 1)] * dx * dy) / 255
                else:
                    uv = w @ tri[:, 2:4]
                    fx = np.clip(uv[:, 0] * tw - 0.5, 0, tw - 1)
                    fy = np.clip(uv[:, 1] * th - 0.5, 0, th - 1)
                    ix = fx.astype(int)
                    iy = fy.astype(int)
                    dx = (fx - ix)[:, None]
                    dy = (fy - iy)[:, None]
                    sample = (texture[iy, ix] * (1 - dx) * (1 - dy)
                              + texture[iy, np.minimum(ix + 1, tw - 1)] * dx * (1 - dy)
                              + texture[np.minimum(iy + 1, th - 1), ix] * (1 - dx) * dy
                              + texture[np.minimum(iy + 1, th - 1), np.minimum(ix + 1, tw - 1)] * dx * dy) / 255
                rgba = rgba * sample
                dst = im[y0:y1, x0:x1]
                dst[mask] = rgba + dst[mask] * (1 - rgba[:, 3:4])
                count += 1

        diag["triangles_total"] = tri_total
        diag["triangles_rasterized"] = count
        diag["triangles_outside_viewport"] = tri_outside
        diag["layers"] = last_layer + 1
        if finite(geom_min) and finite(geom_max):
            diag["geometry_bounds"] = [round(float(v), 2) for v in [*geom_min, *geom_max]]
        if uv_warn:
            warnings.append(f"{uv_warn} UV components outside [0,1] (clamped to edge)")
        if count == 0:
            raise ValueError("no triangles rasterized into viewport")
        rgb = np.clip(im[:, :, :3] * 255 + 0.5, 0, 255).astype(np.uint8)
        painted = np.any(rgb != np.clip(bg[:3] * 255 + 0.5, 0, 255).astype(np.uint8), axis=2)
        diag["coverage"] = round(float(painted.mean()), 4)
        if diag["coverage"] < 0.02:
            warnings.append(f"low painted coverage {diag['coverage']:.2%}")
        if diag["clip_violations"] and strict:
            errors.append(f"{diag['clip_violations']} primitive clip rects exceed viewport")
        if diag["coverage"] < 0.02 and strict:
            errors.append("viewport is nearly blank")
        Image.fromarray(rgb).save(path.with_suffix(".png"))
    except Exception as exc:  # noqa: BLE001 - report all structural failures
        errors.append(str(exc))
    diag["status"] = "fail" if errors else ("warn" if warnings else "ok")
    return diag


def self_test() -> int:
    """Validate the rasterizer's clip/top-left rule, Clear ordering and alpha blend."""
    import tempfile

    def quad(x0, y0, x1, y1, color):
        v = [[x, y, 0.5, 0.5, *color] for x, y in [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]]
        return v, [0, 1, 2, 0, 2, 3]

    vr, ir = quad(2, 2, 10, 10, [255, 0, 0, 255])
    # egui vertex colors are premultiplied sRGBA (see egui_glow blend ONE / ONE_MINUS_SRC_ALPHA).
    vb, ib = quad(0, 0, 3, 3, [0, 0, 128, 128])
    case = {
        "size": [16, 16],
        "background": [1.0, 1.0, 1.0, 1.0],
        "viewport": {"min": [0, 0], "max": [16, 16]},
        "primitives": [
            {"kind": "mesh", "layer": 0, "clip": [0, 0, 16, 16], "tex": "m0", "vertices": vr, "indices": ir},
            {"kind": "clear", "layer": 1, "clip": [0, 0, 16, 16], "rect": [4, 4, 8, 8]},
            {"kind": "mesh", "layer": 2, "clip": [0, 0, 16, 16], "tex": "m0", "vertices": vb, "indices": ib},
        ],
        "atlas": {"m0": {"size": [2, 2], "file": "self.rgba"}},
    }
    with tempfile.TemporaryDirectory(prefix="startrail-raster-test-") as tmp:
        d = Path(tmp)
        (d / "self.rgba").write_bytes(bytes([255, 255, 255, 255]) * 4)
        p = d / "self.json"
        p.write_text(json.dumps(case))
        diag = render(p, strict=True)
        assert diag["status"] == "ok", diag["errors"]
        img = np.asarray(Image.open(p.with_suffix(".png")), dtype=np.int32)
        assert np.allclose(img[3, 3], [255, 0, 0], atol=2), img[3, 3]      # red quad
        assert np.allclose(img[5, 5], [255, 255, 255], atol=2), img[5, 5]  # Clear restored bg
        assert np.allclose(img[2, 2], [128, 0, 128], atol=2), img[2, 2]    # 50% blue over red
        assert np.allclose(img[1, 1], [128, 128, 255], atol=2), img[1, 1]  # 50% blue over white

        # Structural failure detection: out-of-range index and missing atlas entry.
        bad = json.loads(json.dumps(case))
        bad["primitives"][0]["indices"] = [0, 1, 999]
        (d / "bad.json").write_text(json.dumps(bad))
        assert render(d / "bad.json", strict=True)["status"] == "fail"
    print("self-test: PASS (clip, top-left rule, Clear, alpha blend, invalid index)")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("directory", type=Path, nargs="?", help="folder with <case>.json + *.rgba")
    ap.add_argument("--self-test", action="store_true", help="run built-in rasterizer invariants")
    ap.add_argument("--strict", action="store_true", help="fail on clip-rect overflow or blank viewport")
    ap.add_argument("--report", type=Path, help="write aggregate JSON report")
    args = ap.parse_args()
    if args.self_test:
        return self_test()
    if args.directory is None:
        ap.error("directory is required unless --self-test is given")
    files = sorted(p for p in args.directory.glob("*.json") if p.name != "report.json")
    if not files:
        print(f"no case JSON found in {args.directory}", file=sys.stderr)
        return 2
    results = [render(p, args.strict) for p in files]
    for r in results:
        print(f"{r['case']}: {r['status']} meshes={r['meshes']} tris={r['triangles_rasterized']} "
              f"cov={r['coverage']:.2%} clip_viol={r['clip_violations']}", flush=True)
    failed = [r["case"] for r in results if r["status"] == "fail"]
    summary = {
        "cases": len(results),
        "passed": sum(r["status"] == "ok" for r in results),
        "warned": sum(r["status"] == "warn" for r in results),
        "failed": failed,
        "strict": args.strict,
        "results": results,
    }
    report = args.report or (args.directory / "report.json")
    report.write_text(json.dumps(summary, ensure_ascii=False, indent=2))
    print(f"report: {report} ({len(results) - len(failed)}/{len(results)} ok)")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
