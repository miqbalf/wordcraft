# Comment @mentions

Naming a person in a comment or reply with `@`, so the page that hosts WordCraft (craft_office in
Nextcloud) can notify them (MN1; contract: craft_office
`docs/superpowers/specs/2026-12-16-comment-mentions-design.md`).

## In the document

A mention is the comment text `@<label>` with a hyperlink over it that says who it is:

| Who | Link |
|---|---|
| Nextcloud user | `nc:<uid>` (the uid percent-encoded; letters, digits and `-._~@+` stay) |
| Email address | `mailto:<address>` (lower case) |

The link is the record: the list of a comment's mentions is read from its links
(`wordcraft_engine::mention::of_comment`), and changing letters inside the link does not change
who is named. Deleting the `@label` text removes the mention. A comment that names someone gets a
durable id (`w16cid:durableId`) when it has none; the mention's `commentId` is that id and its
anchor is `c:<durable id>`, so a link in the notification finds the comment after saves and
reloads.

### Why this format

- **.docx**: the links are ordinary `w:hyperlink`s in `comments.xml` (with their relationships in
  `comments.xml.rels`), which the writer and reader already keep. Word and LibreOffice show
  `@label` as linked text. Word's own mentions are `mailto:` links over `@Name`, so a mention made
  in Word reads back here as an email mention. No `w15:people` entries are written: they would add
  nothing this app reads, and the link alone round-trips.
- **Live editing**: the comment's text travels as its story (`part/<id>`) and the comment itself
  as `cmt/<id>`, as before. No new value shape enters the room, so the replica schema
  (`wordcraft/2_x3`) is unchanged and old and new editors stay in one room with steps on.
- **Plain-text editing**: the comment field edits plain text. `review.newComment`,
  `review.reply` and `review.editComment` take `mentions` (`[{kind, id, label}]`) and put the
  links back over each `@label`; `review.editComment` without `mentions` keeps the people whose
  `@label` is still there. `review.comments` lists each comment's `mentions` and `durableId`.

## In the window (web, hosted)

- The page's `wordcraft:host` says `mentions: true`; only then does `@` open the picker. The
  picker asks `wordcraft:mention-search {id, q}` 250 ms after the last key and shows at most 8
  rows: Nextcloud users with their name and "Nextcloud user", email rows in italics with
  "Email address", and "can't open this file yet" for anyone without access. Up and Down move,
  Enter or a click picks, Escape closes the list.
- When the comment is in the document for good (solo: the command ran; live: no own step of the
  window waits or runs any more), each newly named person is posted once with
  `wordcraft:mention-send` (at most 10 a message). `needShare` answers bring "<name> can't open
  this file" into the Comments pane with **Share and mention** (`wordcraft:mention-share`) and
  **Cancel**. Results and failures are sentences in the pane and on the status line.
- `focusComment` in `wordcraft:host` opens the Comments pane on that comment once the document
  has it, once per value (the page sends it again on a back-forward cache restore and in its
  closing message).
- The page's codes are shown as sentences with the person's name, never as codes: request
  errors (`disabled`, `bad_request`, `forbidden`, `not_found`, `busy`, `session_expired`,
  `unavailable`), skips (`self`, `invalid`, `already_sent`, `rate_limited`, `notify_failed`,
  `mail_failed`) and share failures (`no_share_permission`, `mail_share_off`,
  `password_required`, `share_failed`, and the skip reasons). A user in `sent` whose email failed
  (`mail_failed`) was told: the pane says only that the email did not go out. Someone not reached
  (`mail_failed` for an address, `notify_failed`, a failed share) may be mentioned again in a
  later edit to retry.

## Desktop

The desktop app has no page to ask: `apps/wordcraft`'s `mention_net` answers the same messages
itself, over HTTPS to craft_office's token routes with the udinCraft launcher's assist token
(header `X-Craft-Assist-Token`, never in the URL or a log):

- `GET {server}/index.php/apps/craft_office/assist/v1/mentions/search?fileId=&q=`
- `POST …/assist/v1/mentions/notify` and `…/mentions/share`, body
  `{fileId, commentId, mentions, excerpt, anchor}`.

The answers are the page routes' ones, checked before sending and read as the page does (the
shared reader is `ui-egui`'s `mention::wire`). Mentions are on only while the window edits a file
live (`--live-session`) and that session file holds a usable assist token; `fileId` comes from
the same file. Without one (no token, expired, refused, or the window fell back to editing a
copy) there is no picker, and mentions made elsewhere keep their links and show as `@label`. One
code differs from the page: a 401 (the token was refused) is `signed_out`, "sign in through
udinCraft Launcher", and turns mentions off until the launcher renews the token.
