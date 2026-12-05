# Demos and prototype artwork

For actual execution footage, record the CLI and render its terminal stream:

```sh
python scripts/demos/record.py coding --cast /tmp/aria-coding.cast
python scripts/demos/render.py --cast /tmp/aria-coding.cast --gif /tmp/aria-coding.gif
```

Recording uses a POSIX terminal (macOS/Linux), the selected installed CLI, its
normal runtime behavior and the scenario's fixture project. Install `pyte` for
capture and `pyte`/Pillow for rendering. Rendering supports Menlo, DejaVu Sans Mono
or Windows Consolas. Review the
recording before explicitly replacing published assets in `docs/assets/`.

`prototype_tui_artwork.py` draws a fixed illustrative transcript. It does not
execute an agent, run tests, verify tool results, or demonstrate current runtime
behavior. It requires an explicit output directory and uses prototype filenames:

```sh
python scripts/demos/prototype_tui_artwork.py --output-dir /tmp/aria-prototype
```

An optional `--screenshot PATH` copies a supplied screenshot as
`prototype-home.png`. There is no implicit lookup of developer-specific files.
Do not present this artwork as an execution recording or validation result.
