# App icon

A roll of film, coming off the roll toward you. It comes in light and dark, and in three drawings, because the full
one can't be read when it's small:

- `full-light.svg`, `full-dark.svg`: for 128 px and up.
- `small-light.svg`, `small-dark.svg`: for 64 px. One turn, one picture, and fewer, bigger holes.
- `tiny-light.svg`, `tiny-dark.svg`: for 16 and 32 px. No holes, and heavier lines.
- `AppIcon.icns`: the light ones, each at its sizes. The app sets it when it starts (`native::set_icon`).

`draw.py` makes all of these. After changing it, run it and commit what it writes. It needs Shapely, librsvg
(`brew install librsvg`) and macOS's `iconutil`:

```bash
python3 -m venv /tmp/icon && /tmp/icon/bin/pip install shapely
/tmp/icon/bin/python app/icon/draw.py
```
