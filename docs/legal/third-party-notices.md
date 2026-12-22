# Third-party notices

Provider icons bundled in `frontend/public/provider-icons` are vendored from
`@lobehub/icons-static-svg` version 1.91.0, Copyright LobeHub, and are used
under the MIT License. Brand names and logos remain trademarks of their
respective owners.

The offline compatibility export includes local copies of the Claude Code, Codex and Devin color marks
from the same package. WorkBuddy and CodeBuddy come from the shared catalog
described below. The exported file hashes are in `docs/assets/compatibility/manifest.json`.

The frozen `provider-presentation.json` catalog is an explicit release export of
TokenSwitch's shared provider display data and existing Server icon assets (not
UI components). Its LobeHub assets retain the MIT attribution above. CodeBuddy
is attributed to LobeHub 1.95.1; the exact WorkBuddy package version is not
established. WorkBuddy includes a viewBox adjustment. Each asset has a content
hash; no build, test or runtime reads another checkout or fetches icon URLs.
Historical MIT-licensed icon collection adaptations retain
Copyright (c) 2025 Jason Young; this attribution does not add a technical input.

Muse Code uses the Meta mark displayed on its subscription product page. The
`muse` asset for Muse Web is the favicon published by Meta on muse.ai.
[Muse Code product page](https://dev.meta.ai/products/muse-code) · [Muse Web favicon](https://muse.ai/images/favicon/app-squiggle.svg)

The FreeHand Agent mark in `frontend/public/agent-icons/freehand.svg` is an
unmodified copy of `src/freehand/web/favicon.svg` from microsoft/FreeHand
(commit `f0e2395f46d0`, also published at
[microsoft.github.io/FreeHand/favicon.svg](https://microsoft.github.io/FreeHand/favicon.svg)),
Copyright (c) Microsoft Corporation, used under the MIT License. SHA-256
`d1dc05d0a29946bf085045cfd2bbff9a8d1a21503de9ae9b83263462e5611077`. The name and mark remain the property of their owner.

Some built-in request moderation rules in `src/request_moderation/builtin.rs`
are adapted from two MIT-licensed projects, and each adapted rule names its
source in its `source` field:
- **codex2api:** the Chinese and English action-plus-target patterns come from
  `security/promptfilter/patterns.go`. The project declares the MIT License in
  its README and ships no separate copyright line.
- **LiteLLM:** the English signal words come from the
  `litellm_content_filter` category lists. Copyright (c) 2023 Berri AI.

The patterns were rewritten as TokenSwitch rule definitions (normalized text,
proximity and exclusion terms), and no code was copied.

```text
MIT License

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

Rust and JavaScript dependencies retain their own licenses. `Cargo.lock` and
`frontend/package-lock.json` are the authoritative dependency inventories for
a particular build.
