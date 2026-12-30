# Prismarine menu and matchmaking roadmap

This is a design plan, not a list of shipped features. For playable builds and
current controls, see the [private trial guide](private-trial.md).

**Goal:** Launch TH19, find someone to play, and play several matches without
leaving the game. A small community should be able to see where the activity
is, even if players are using different versions. Casual play needs no account.

**UI preview on `feature/ingame-ui`.** The two choice menus use TH19’s VS
selection background. Room forms and the directory use custom panels. Without
a configured service, the directory shows labeled sample data. Named private
rooms are local UI only; use launcher invitation codes to play. Local native
tests have played consecutive matches on one connection, not switched opponents.

## Agreed player experience

```text
TH19 main menu (keep all original entries)
  Prismarine
    Play Matches
      Public Rooms
        Browse the shared list
        Create Public Room
      Private Room
        Enter room name
      Quick Match
    View Replay           newest local recordings first
```

This tree describes actions, not a requirement to add a screen at each level.
Open the list directly from Public Rooms. Keep ranked out of the initial menus.

- **Title:** Prismarine should feel like an extra selectable entry alongside
  the stock entries, as in Junowen. Cancel returns to the title with Prismarine
  selected. Normal title navigation must still work without a server.
- **First submenu:** Reuse the existing Prismarine menu look for Play Matches
  and View Replay. Similar typography is enough. Do not reproduce slow TH19
  transitions just to match the game.
- **Matchmaking:** Prioritize instant cursor movement, readable text at 640×480,
  a clear selection and fast backtracking. No animation should delay input.
  Support the existing P1 keyboard and controller controls for navigation.
  A held confirm must not activate the next screen. Cancel should work during
  searches, and failures should leave a usable menu.
- **Launcher:** Keep game folder, display and input settings, local display name
  and a fallback way to play during migration. Put linked executable selection,
  optional sign-in and updates here, not in the middle of joining a match.

## Implementation order

Unchecked items describe work still to verify, even where a prototype exists.
Each milestone ends with an observable test. No account, ranking service or
spectator transport is required for the first playable menu.

### UI-1 — Title entry and first submenu

- [x] Inspect title cursor movement, entry count, drawing and dispatch. Use a
  virtual row below Online VS Mode, keeping the eight stock dispatch slots
  and game executable unchanged.
- [x] Add Prismarine, Play Matches and View Replay. Separate
  local menu navigation from network availability. Preserve the old launcher
  path while this is experimental.
- [x] Keep the virtual row highlighted during VS dispatch. Use a fixed heading,
  centered choices, turquoise focus and dark idle text. Check the native screen
  transition, replay list, held Shot, Charge/Bomb cancel and stock VS return
  with `--menu-test` and client screenshots.
- [ ] Check physical keyboard and controller mappings and full stock gameplay.
  Check first-run behavior separately; the test uses existing score files.

**Done when:** a player can enter and leave Prismarine repeatedly, then use a
stock option normally. View Replay plays a saved match without a room or peer.

### UI-2 — Play Matches and named private rooms (next)

- [x] Add Public Rooms, Private Room and Quick Match with large choices, no
  control legend and fixed warning placement. Keep remote work on the launcher.
- [x] Add separate left-aligned public and private forms. Use a focused text
  editor with case preserved, paste, deletion and Ctrl+Backspace to clear.
  Remember only the last submitted private name locally. Validate instead of
  silently truncating. Private submissions do not go over the network.
- [ ] Let both players enter the same **case-sensitive** name. The first waits;
  the second joins. Resolve simultaneous arrivals at the service, not with
  separate client-side lookup and creation. Never publish private names.
- [ ] Confirm keyboard layouts, real clipboard paste, focus changes, mouse
  and controller behavior with human input, not just scripted edits.
- [ ] Distinguish room full, game/patch mismatch, Prismarine build mismatch,
  incompatible rules and connection failure. Show what to change. A named
  room is unlisted, not password-protected; retain code invites as a fallback.
- [ ] Show waiting and connection status, hand off to synchronized selection,
  and exercise the existing rematch flow with human controls.

**Done when:** two players can meet by name, change characters and cards for
match two, and leave with verifiable recordings. Also test a third arrival,
cancellation followed by retry, and peers on mismatched builds.

### UI-3 — Public directory and casual Quick Match

- [x] Show a scrollable directory with selection details, keyboard navigation,
  clickable rows and room creation. Use a translucent navy panel, turquoise
  accents, pink warnings and proportional Segoe UI text. Offline examples
  demonstrate stock, patched and full rooms and cannot dispatch joins.
- [x] Show incompatible listings in the live browser. Refresh every seven
  seconds, follow the selected room by ID and recheck the advertisement
  before connecting. Never turn a stale selection into a different join.
- [ ] Advertise host names, occupancy and phase safely. These are examples
  offline and unknown on live listings; currently only titles are public.
  Distinguish a room filling from a network failure on a join race.
- [ ] Show activity by version. Count **public rooms** unless the service really
  measures distinct online players. Distinguish stock 1.10c and balance patch
  revisions, not Steam versus standalone when those builds interoperate. A
  label is not proof of compatibility or of rollback support for a patch.
- [ ] Support public hosting and direct selection without skill brackets.
  Quick Match automatically joins an eligible waiting room for the active
  version and rules. Never silently switch executables or game versions.

**Done when:** a mixed-version list stays navigable through refreshes, explains
why an incompatible room cannot be joined, and lets compatible players connect
by selection or Quick Match. Verify with empty, full and stale listings too.

### UI-4 — Leave a room and find another opponent

- [ ] Separate game-process lifetime, opponent connection and individual match.
  A casual rematch keeps the connection. Leaving closes the room, finalizes
  its recordings and clears peer-specific state without losing launcher settings.
- [ ] Return to Play Matches, connect to a different opponent and return to the
  stock title. Keep the safe exit path if teardown cannot be verified. Never
  discard allocation ownership or skip compatibility checks to keep TH19 open.

**Done when:** one launch supports A vs B, a rematch, then A vs C with separate
session logs and no stale input, scores, settings or peer messages.

### Launcher work — independent of the menu milestones

- [ ] Link named installations to executables and select one before launch.
  Show the detected game and patch version. Test existing game and display
  settings when switching between installations.
- [ ] Add an **Update** button. Show the installed and available Prismarine
  versions and the GitHub Release notes before confirmation. Verify the package
  before replacement, preserve configuration and recordings, and keep the last
  working build on failure. Do not replace a running game or mix adapter builds.
- [ ] Add optional sign-in when the account service exists. Guests can choose a
  local name and play casually with an unverified label. Only authenticated
  accounts can claim a verified name, display an official rating or play ranked.

## Later features and constraints

These are directions to preserve, not prerequisites or commitments to a release.

### Replay and spectating

Local playback uses the recorded selections, per-round seeds, confirmed input
pairs and victory movement. See [the trial guide](private-trial.md#replays).
Returning to the list without relaunching, seeking and speed controls are future work.
A viewer must not participate in rollback or delay either player. Joining in
progress, catching up, bandwidth and spectator limits need separate experiments.
Keep room visibility, player occupancy, match phase and spectator permission
separate. A full room is not necessarily a closed room.

### Ranked play

- Use the same directory as casual matches with a ranked/casual filter, not
  isolated rating pools. Add ranked and unranked Quick Match choices. Anyone
  eligible may challenge anyone regardless of rating. Scale Elo changes by the
  rating difference. The aim is motivation, not perfectly fair matchmaking.
- Require authenticated players and one enforced ruleset. Proposed session:
  one character select, one first-to-two match, then leave the ranked pairing.
  No automatic multi-set series or changing characters midway through a set.
- Keep account identity distinct from display name, room, connection and match
  IDs. A verified player may show a rating in casual as well as ranked rooms.
  Keep profiles, match history, rating/rank graphs and review of suspicious
  repeated matches on the website. In-game, at most show a badge or number.
- Do not accept a result solely because one client claimed victory. Decide
  result verification, disconnects, rematch farming and rating policies before
  enabling rated games. Small-population opponent selection remains a limitation.

### Tournament groups (low priority)

If needed, a named private group can scope the same directory to its own set
of matches. Commentators could move between watchable games and players could
find waiting opponents. No separate browser, bracket manager or chat is planned.

## Open decisions

The following defaults are recommendations, **not settled requirements**.
Revisit each when its feature is built, rather than adding inactive controls now.

| Question | Working recommendation | Decide by |
|---|---|---|

| How should controllers enter names? | Start with physical keyboard and paste. Add an on-screen keyboard later if controller-only players need one. | After private trials |
| What characters, whitespace and lengths are legal in names? | Define one client/server policy and test pasted text. Preserve case. | UI-2 |
| How should casual rules and delay be chosen? | Begin with current trial rules and host delay; show settings before joining. Expand only when combinations are tested. | UI-2/3 |
| Mouse support beyond room panels? | Test scaled hit areas in fullscreen and borderless modes before extending to the native menus. | UI-3 |
| How to display occupancy and phase? | Show `1/2` or `2/2` players, add `Selecting` or `Playing` when reported, and count viewers separately. Never show `5/2`. | UI-3 |
| Can we show ping before joining? | Only label a real peer measurement as opponent ping. Show unknown until measured; server RTT is not peer RTT. | UI-3 |
| What if Quick Match finds nobody? | Offer to host or keep searching. Resolve simultaneous searches without leaving two people waiting separately. | UI-3 |
| What happens to full public rooms? | Once viewing works, keep watchable rooms listed with **Watch** instead of **Join**. Hide full non-watchable rooms. A stale join reports full and offers Watch only if allowed. | Spectating |
| Should private rooms allow spectators? | Default to players only. If enabled later, let the host opt in at creation; require the private name and never advertise the room publicly. Decide whether the opponent must also consent. | Spectating |
| How should ranked sessions end and ratings be shared? | Return to the directory after one first-to-two. Decide separate ladders by patch, repeat-opponent handling and any in-game badge later. | Ranked design |
| How should updates be distributed? | Use GitHub Releases for discovery and notes. Choose release channels, package verification and recovery before shipping installation. | Launcher updater |
