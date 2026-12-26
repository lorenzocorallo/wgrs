---
name: gpui-text-traps
description: "How gpui 0.3 text hides or changes characters: line breaks, ligatures, invisible code points; matters where a person approves a text"
metadata:
  type: reference
---

Learned on 2026-12-25 while making two different commands never look the same on the wgrs import page:

- A space at the end of a wrapped line leaves nothing to see, and gpui also breaks after `/` and `-`. So `rm -rf /home/ x` and `rm -rf /home/x` can be pixel for pixel the same.
- U+200B allows a break after a visible mark, U+2060 after punctuation forbids one. Both were invisible in all 7 monospace fonts that were tried.
- If a word fills a line exactly, a mark after it moves to the next line, whatever is done.
- Programming fonts join `!=`, `->`, `>=`. Only `calt`, `liga` and `clig` = 0 together turn that off; the code editor inherits it from its parent.
- A `·` for a space is taken for a period: `/ cache` and `/.cache` differed in 3 to 20 pixels. A background behind the dot (`HighlightStyle::background_color`, as high as the line) made that 120 or more.
- `HighlightStyle::color` is blended over the text colour, so the text colour with an opacity changes nothing. Use an opaque colour to make a part fainter.

**How to apply:** compare screenshots of confusable pairs over many widths, with the colours removed, and count the pixels that differ. "Not equal" is not enough: a person has to see it. See also [[gpui-event-delivery-traps]] and [[wgrs-testbed-gotchas]].
