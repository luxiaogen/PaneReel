---
name: Bug report
about: Something PaneReel does (or doesn't do) that you think is wrong
title: ''
labels: bug
assignees: ''
---

**What happened**

A clear description of what PaneReel did that surprised you.

**What you expected**

What you thought should happen instead.

**To reproduce**

1. Start PaneReel with `…`
2. Open these windows: `…`
3. Press `…`
4. Observe `…`

**Environment**

- Windows version (run `winver`):
- PaneReel version (run `panereel --version`):
- Architecture: `x86_64` / `aarch64`
- Active monitors (paste `panereel-ctl list-monitors` output):

```
<paste here>
```

**Configuration**

A minimal `config.kdl` that reproduces the issue. If you can't reduce it, attach
the full one — but please redact anything personal.

```kdl
<paste here>
```

**Logs**

Share only relevant lines after redacting private paths and window titles.

```powershell
Get-Content "$env:LOCALAPPDATA\panereel\panereel.log" -Tail 50
```

```
<paste relevant lines here>
```

**Anything else**

Screenshots, video, or extra context.
