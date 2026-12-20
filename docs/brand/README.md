# Brand

**Slogan:** The git client for the age of AI.

| File | Use it for |
|---|---|
| `lockup-light.svg`, `lockup-dark.svg` | The wordmark over the slogan. The README's hero. |
| `wordmark-light.svg`, `wordmark-dark.svg` | The icon and "gitten" alone, where the slogan would crowd. |
| `social-preview.png` | 1280×640, for the repository's social preview (GitHub: Settings → General → Social preview). |
| [`../../desktop/assets/icon/`](../../desktop/assets/icon/) | The app icon itself; `small.svg` is the version drawn for 16 and 32 px. |
| [`../images/promo.mp4`](../images/promo.mp4) | The 30-second tour, 1920×1080, silent. `promo.webp` is the same at 1100 px, 15 fps, for READMEs: GitHub plays an animated image inline but never a video kept in the repo. |

Pick the light or dark file by the background it sits on, never by taste: the
ink and the sparkle are tuned for contrast against one or the other. In
Markdown, a `<picture>` with a `prefers-color-scheme: dark` source does that
for you.

The type is [Fredoka](https://fonts.google.com/specimen/Fredoka) (SIL OFL 1.1):
SemiBold for "gitten", Medium for the slogan. Every letter is outlined, so the
files need no font installed and look the same everywhere. The dot of the
**i** is the icon's sparkle, and **AI** in the slogan takes the sparkle's colour.

| | Light ground | Dark ground |
|---|---|---|
| Ink | `#16141d` | `#f1edf8` |
| Slogan | `#5d5870` | `#b7b0c8` |
| Sparkle, **AI** | `#10b5a2` | `#4ce6d2` |

The video's footage is the real window, recorded headless by Rune's `--video`
from a script of taps and keys (the same script format `desktop/scripts/shot.sh`
takes), on a scratch clone with a few demo branches. The title cards, captions
and terminal were drawn separately and cut together with ffmpeg.
