# Prismarine Versus | Play a friend

Both players need the same Prismarine ZIP and clean TH19 v1.10c. Steam and
standalone can play together. Junowen, thcrap and the balance patch are
unsupported in this trial. Check the build ID in BUILD.txt if unsure.

1. Close TH19. Extract Prismarine outside the game folder and open
   `Play-Rematches.cmd` for multiple matches or `prismarine-versus.exe` for
   a single match. Both players must use the same option. Sign in to Steam
   if applicable. Choose Game folder
   if needed. In Display, set frame skip to 0 and turn off the startup
   prompt. Different resolutions are allowed.
2. Choose a username (1–24 letters, digits, spaces, dots, hyphens or
   underscores). It is saved in `username.txt` beside the launcher and
   shared with your opponent. Host selects Host room and Copy code. Send the code privately.
   Guest pastes it and selects Join room. The host can leave delay on
   Auto or choose 0 to 9 frames. If the direct connection stalls, leave
   both launchers open for up to two retries with the same code.
3. Focus TH19 and let Prismarine navigate. Both players use their own P1
   controls. Host plays P1 and guest plays P2. Tap arrows to choose a
   character. Hold focus or Shift and tap left or right to change cards.
   Tapping focus alone advances one slot. Press shot to confirm or bomb
   to undo before both players confirm.
4. You can hold a direction during WAIT. Play starts at GO. Keep TH19
   focused between rounds. The winner can move for another second
   after a knockout. Leave Prismarine open until cleanup finishes.

All 19 characters and 39 starting card slots are selectable. Some
combinations can still stop the match. Picks stay fixed for the match.
The trial uses Lunatic, two lives, 300 seconds per round and first to
two wins. The roster unlock and rules apply to this session. By default,
create a new room for a rematch.

## Replays

Choose **Play in TH19 → Prismarine → View Replay**. No room, second game
or Internet connection is needed. Up/down selects, left/right jumps nine
rows, Shot plays, and Charge/X or Bomb returns. You can also click the
selected row. Use the launcher's Cancel button to stop playback early.

After a multiplayer session ends, keep the launcher open through cleanup.
Completed matches are saved individually in `replays` beside the launcher.
Check the launcher for the number saved. If saving fails, keep the log ZIP
and use **Import replay logs…** to retry. Copy `.pmr` files into the same
folder in a new installation to keep them.
They include the opponent's display name, not your room code or game files.
The newest 320 are shown. Matchups are P1 vs P2. Time totals the recorded
combat updates across all rounds at 60 Hz, not menus, loading or lag. Dates
are local `dd/mm/yyyy`.

Use **Import replay logs…** in the launcher to read one of your original
`-logs-host.zip` or `-logs-guest.zip` archives. You only need your own ZIP.
For rematches, import the whole session: a split recording can lack the
previous match's enemy counters. Playback requires the stock v1.10c arena
trial. Older logs must identify a compatible `-arena` build (starting with
`5fa9ddd0-arena`); earlier builds shared gameplay RNG with loading effects.
If the recording date is unavailable, the ZIP modification date is used.
Duplicates are not overwritten.
Incomplete, desynced or incompatible recordings may not import. Keep the
original logs for diagnostics: one recording cannot independently prove
that both players saw the same match.

Playback automatically selects both recorded characters and cards and
checks the original game state through each round. If playback diverges it
stops rather than showing a different result. TH19 closes after playback;
choose Play in TH19 again to watch another match.

## In-game menu preview

Choose **Play in TH19** in the launcher, then **Prismarine** below Online VS
Mode. No server is needed to explore the menus. Select Play Matches for:

- **Public Rooms**: without a signaling URL the list shows ten labeled examples.
  Move up/down to scroll or click a row to select it, then confirm to try joining.
  Left jumps to Create Room and right to Refresh. Live listings may not report
  the host or occupancy. Examples never contact real players.
- **Private Room**: try a case-sensitive name. Join or Create remembers only
  the last submitted name in `%APPDATA%/Prismarine/last-private-room.txt` on
  this PC. It does not send the name or connect yet. Use launcher codes for play.
- **Quick Match**: offline, shows an unavailable message. With a configured
  service, searches for a compatible listing and hosts if none is available.

Select the name field to edit. Enter accepts, Esc discards, Ctrl+V pastes,
Ctrl+Backspace clears. While typing, Z/X/C enter letters. Outside the editor,
Shot confirms; Charge/X or Bomb goes back.
The in-game connection handoff is experimental; use the launcher for trials.

## Experimental rematches

Both players should double-click `Play-Rematches.cmd` in the extracted
folder. This sets `PRISMARINE_REMATCH=1` for just that launch. Alternatively,
run these commands in PowerShell from the new trial folder:

```powershell
$env:PRISMARINE_REMATCH = '1'
.\prismarine-versus.exe
```

The room, seats and delay persist. After match point, let the victory
dialogue advance automatically. To stop, either player can press **F10**
while TH19 has focus and the returning-to-select prompt is visible. Both
sides exit after the transition. Otherwise, pick characters and cards again
and play from 0–0. A desync, failed teardown, timeout or disagreement stops
the session instead of carrying uncertain state into another match.

Keep the launcher open through cleanup. Share one ZIP per player with the
same session ID, and include the match and round numbers. For analysis, split
the original ZIPs into a **new** folder before using the single-match tools:

```powershell
python -B scripts/split-session.py HOST.zip GUEST.zip split-logs
```

The command prints each match number and derived ID. Run `verify-versus.py`
on each resulting host/guest pair, host first. A completion marker alone
does not verify inputs or worlds. The split ZIPs retain session metadata and
post-match diagnostics but omit the redundant inputs file. Keep the originals.
The first live check should change characters and cards for match two, then
end with F10 and verify both matches. Local two-instance playback has passed
five consecutive matches. Human Internet rematches remain experimental.

## In-game public rooms (development builds)

For public rooms both players need the same Prismarine build and a configured
`PRISMARINE_SIGNAL_URL` pointing to the same Prismarine room server (WSS,
or WS on loopback for development). The default private-code service has no
public directory. Neither a username nor a room name is an invitation code.

Choose **Play in TH19 → Prismarine → Play Matches**.

- **Public Rooms → Create Room**: edit your title, accept, then confirm
  Create Room. Use up to 24 ASCII letters, digits, spaces, dots, hyphens
  or underscores. Leading and trailing spaces aren't accepted.
- **Public Rooms** shows nine rooms at a time, including other versions.
  Up/down wrap through rooms; left/right select Create Room or Refresh.
  Select a room to see why it can't be joined. The live list refreshes every
  seven seconds. The launcher rechecks the selected listing before joining.
  Player names and seat counts are examples offline and unavailable live.
- **Allow spectators** on the public and private forms is a preview control
  only. Toggling it does not publish a spectator policy or enable watching.
- **Quick Match** joins the first compatible listing or opens a public
  `Quick Match` room if none is available. If both players host at once,
  cancel one search and join from the browser. This is not a ranked queue.
- Press bomb while waiting to cancel. Once connected, the game navigates
  to character select. The host's delay setting applies.

Room titles and build/rule summaries are public. Keep personal information
out of titles. Usernames travel over the peer connection, not in the listing.
Direct play shares network addresses with the opponent. The launcher logs
connection status, including the opponent's username. Single match by default.

For a standalone smoke test, `prismarine-versus.exe --menu-test` checks
navigation, sample listings, scripted edits and stock VS dispatch without
connecting to a room server. With a clean standalone install and existing
score files, `python -B scripts/capture-menu.py --launcher PATH_TO_EXE
--game TH19_DIRECTORY --output target/ui --width 640 --burst` also captures
TH19 client screenshots in a fresh folder. Use `--width 1280` for the
larger window. The helper changes only a temporary copy of the profile.

## Experimental arena builds

A build ID ending in `-arena` uses a 512-slot enemy pool (about 13 MiB
per game), with native allocation when full. It compares checkpoint pages
in place and shares the zeroed starting image of arena enemies. No setup
flags are needed. A loading animation uses a separate random stream to
avoid changing gameplay when one PC loads more slowly. Later rounds can
have different waves from older builds. Use the same ZIP on both PCs.
If a match stops, keep both logs.

## Optional 4 GB copy

With stock standalone v1.10c selected, choose **4 GB copy** and pick a
destination with about 675 MB free. Prismarine selects a new TH19-4GB folder
and leaves the original installation alone. Use Game folder to switch
back. The copy allows more virtual address space on 64-bit Windows.
It may help with memory exhaustion. It does not raise the frame rate
or remove Prismarine's object limits.

Your opponent can use Steam, standalone or the same 4 GB edition.
Steam installs cannot be converted by this option. An existing standalone
4 GB install also works if its executable matches and its folder is clean.
Keep Junowen and other modules out of the selected folder.

## If something goes wrong

- A DESYNC warning marks the first differing update in a round. You
  can keep playing, but the match remains unverified even if the states
  agree again. Different inputs or scores, unsafe rollback and lost
  connections can stop play. Timeouts and simultaneous knockouts can
  also end the trial early.
- Click Open logs on each PC. Share both ZIPs with the same ID, such as
  1234567890abcdef-logs-host.zip and 1234567890abcdef-logs-guest.zip.
  Include the round and what happened just before the problem. Keep the
  whole ZIP. The inputs file alone cannot verify game state.
- If setup failed before a match ID appeared, share the corresponding
  attempt-ID-session.txt from each PC. The attempt IDs are local.
- For a detailed repeat, set PRISMARINE_FULL_LOG=1 on both PCs before launch.
  Either player can set PRISMARINE_STRICT=1 to stop on the first mismatch.
  Remove the variables to return to the defaults.
- If the TH19 window disappears, leave Prismarine open while it collects
  logs. Check Task Manager for `th19.exe` if the launcher reports a PID.
  If **Play in TH19** timed out before finding an opponent and the launcher
  offers a retry, wait until TH19 has exited, then choose **Play in TH19**
  again from the same extracted trial. It moves the verified menu files to
  `logs/menu-*.backup` before relaunching. It never ends a game process.
- For other interruptions, close TH19 before restarting. Check for
  leftover d3d9.dll and modules in the game folder. Back up any JSONL
  logs. Only move files you verified belong to the trial by comparing
  them with th19loader.dll and th19_prismarine.dll. Keep unrelated files intact.

## Delay and connectivity

The HUD shows your side, input delay and peak rollback over 60 updates.
The input indicators include predictions. U/D/L/R are directions, S is
shot, C charge, B bomb and F focus. Auto estimates one-way travel from
the host's setup ping and reserves four frames for rollback. A zero
delay setting can be normal even around 130 ms round trip.

The host waits up to 15 minutes for a guest. Prismarine uses the public Magic
Wormhole mailbox for encrypted setup, Google STUN for address discovery
and direct WebRTC for gameplay. Your opponent can see your network
addresses. Some networks block direct connections. If you have a Prismarine
room server with TURN, set PRISMARINE_SIGNAL_URL to its wss endpoint on both
PCs. PRISMARINE_TH19, PRISMARINE_STEAM and PRISMARINE_STUN_URL override local defaults.

## Included loader

The unmodified th19loader by Progre is distributed with its GPL license
and corresponding Junowen source archive at revision
db097d8898623283d48a820acc121303cd60f8dc.
From that source directory use cargo build --locked --release -p th19loader
with the i686-pc-windows-msvc target installed. The archive is included
for source access. You do not need to unpack it to play.
