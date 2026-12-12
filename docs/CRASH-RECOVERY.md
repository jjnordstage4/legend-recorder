# Crash recovery — design plan (not implemented)

Status: **not implemented** in 0.1.0. A crash, forced quit, power loss, or an
interrupted finalization can leave a partial MP4. Legend does not currently
repair it or detect it on the next launch. This document is a P2 plan, not a
description of current behavior.

## Goals

1. Never overwrite or delete the last complete recording because a new one
   failed.
2. Detect unfinished recordings on the next launch and distinguish them from
   normal files.
3. Preserve as much playable data as the container allows without pretending a
   damaged file is complete.
4. Keep the recovery code local and dependency-light; no upload or network.

## Proposed design

### 1. Predictable in-progress name and journal

Before starting a capture, reserve a unique path and create `<name>.legend.json`
next to it:

```json
{
  "schema": 1,
  "output": "/path/to/Recording.mp4",
  "started_at": "2026-12-01T17:30:00-07:00",
  "backend": "macos-sck",
  "fps": 30,
  "width": 1440,
  "height": 900,
  "pid": 1234
}
```

Write the journal atomically (temporary + rename) and fsync the parent directory
where the platform supports it. Remove the journal only after the MP4 has been
finalized and validated non-empty.

### 2. Container strategy

- **macOS (AVAssetWriter):** AVAssetWriter's MP4 writer is not crash-safe
  mid-file. The safe increment is a periodic finalize/rotate approach (short
  segments, then concatenate/remux with AVFoundation), or a VideoToolbox +
  fragmented-container writer. That is a larger change and must not be simulated
  with a fake "recovered" file.

### 3. Startup detection

On launch, scan only the configured output directory for `*.legend.json` whose
PID is not alive. Show a "Unfinished recording found" card with:

- the output path and last known duration/size;
- **Play** (open the partial file only if a container probe succeeds);
- **Attempt repair** (AVFoundation remux to a new file; never modify the original);
- **Discard** (explicit confirmation, moves the partial to Trash or deletes only
  after the user confirms).

Do not silently delete journals or partials. Do not label a file "Recovered"
unless a probe confirms a video stream and a readable duration.

### 4. Validation

- Require a non-zero file size and at least one video stream.
- Probe duration and dimensions; compare with the journal but do not require an
  exact match (a crash can truncate the last GOP).
- Keep the original partial and the repaired copy separate.
- Surface the probe error to the user if repair fails.

### 5. Tests

- Unit-test journal serialization, atomic write, stale-PID detection, and
  path-collision handling.
- Add a macOS manual test that kills the app during a recording; expected result
  is an explicit "unfinished" state, not a claimed success.
- Never use a mocked "recovered" file as proof of real crash recovery.

## Why it is not being implemented in this audit

The macOS writer needs container work, startup UI, and destructive-file
confirmation. Shipping a half-implemented recovery that deletes or relabels user
files would be worse than the current honest "partial file may remain"
limitation. The journal format and fragmented-writer design can be implemented
first; the AVAssetWriter path requires a deliberate writer change.
