# rexcode-test

Compares a reference UI capture with a candidate capture. Each capture is a PNG
and a JSON file of semantic metadata. The acceptance defaults come from the
[parity loop](../../plans/parity/README.md).

## Command line

```sh
cargo run --release -p rexcode-test -- \
  --reference-image ref.png --reference-metadata ref.json \
  --candidate-image new.png --candidate-metadata new.json
```

| Option | Default | Meaning |
| --- | --- | --- |
| `--min-ssim` | 0.99 | Lowest accepted whole-image similarity |
| `--min-region-ssim` | off | Lowest accepted similarity of any 64-pixel tile |
| `--geometry-tolerance` | 2 | Allowed movement of each element edge, in logical pixels |

The JSON report goes to standard output. Exit status is 0 when the captures
match, 1 when they differ and 2 when the comparison could not run.

```json
{
  "passed": false,
  "similarity": {
    "score": 0.973,
    "worst_region": {"x": 64, "y": 64, "width": 74, "height": 46, "score": 0.81}
  },
  "findings": [
    {"kind": "geometry", "subject": "send", "detail": "edges moved: left by +6.00, right by +6.00"}
  ]
}
```

## Metadata

All rectangles are in logical pixels relative to the viewport. The PNG must
measure `viewport × scale`, rounded to the nearest pixel.

```json
{
  "version": 1,
  "viewport": {"width": 200, "height": 120},
  "scale": 2,
  "nodes": [
    {
      "id": "send",
      "role": "button",
      "label": "Send",
      "value": "",
      "parent": null,
      "bounds": {"x": 120, "y": 70, "width": 60, "height": 30},
      "clip": null,
      "text_truncated": false,
      "states": ["enabled"],
      "actions": ["click"]
    }
  ],
  "focused": "send",
  "focus_order": ["send"],
  "interactions": [
    {
      "name": "activate",
      "input": "key:Enter",
      "target": "send",
      "focused": "send",
      "effects": ["message_sent"]
    }
  ]
}
```

A node requires `id`, `role` and `bounds`. `nodes`, `focus_order` and
`interactions` are required at the top level, and `nodes` must not be empty.
Unknown fields are rejected. `id` values must be stable across both
implementations; the capture adapter is responsible for mapping them.

## Checks

- **Pixels** — SSIM with an 11×11 Gaussian window, computed for premultiplied
  red, green, blue and alpha. The weakest channel is the score. Embedded gamma
  and colour profiles are ignored, so render both sides in the same colour space.
- **Controls** — missing or extra nodes, and changed role, label, value, parent,
  states or actions.
- **Geometry** — any edge moving further than the tolerance.
- **Clipping** — new truncation, or more than half a logical pixel hidden by the
  viewport or `clip` compared with the reference. Clipping present in both, such
  as a partly scrolled row, is accepted.
- **Focus and interaction** — focused node, focus order, and each step's input,
  target, resulting focus and ordered effects.

A high similarity score can hide a small difference on a large screen, and the
tool only compares what the adapter recorded. It does not drive the application
or prove interaction parity by itself. Capture real input as described in the
parity loop, and leave both `interactions` lists empty only for static screens.

## Library

Load captures with `RgbaImage::read_png` and `Metadata::read_json`, then call
`compare` with `Thresholds::default()`. Check `Report::passed`; use
`Report::has` to assert a particular `FindingKind`.
