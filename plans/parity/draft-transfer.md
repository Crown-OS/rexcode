# Draft transfer comparison

The audited reference is Zeron 1b961e63. The published Linux zgx 0.4.1
runner was used in an isolated profile. Running `zgx test ui draft` from
`apps/zgx` passed 43 upstream cases. That count covers the reference only.
The runner is a released binary, not a build of Zeron’s pinned zgx dependency.

| Reference scenario in chat_draft_lift.test.luau | Rexcode test | Outstanding |
| --- | --- | --- |
| Line 6, move a draft across chats | moving_a_draft_keeps_existing_words_and_blank_lines | Chat reference chips and click-through |
| Line 28, ignore an empty draft | draft_transfer_preserves_the_destination_through_semantic_actions | Paired captures |
| Line 37, preserve destination then append two line breaks | draft_transfer_preserves_the_destination_through_semantic_actions | Paired captures |

Run `scripts/check-desktop.sh` to exercise CrownUI semantics, message delivery
and the model. The transfer slot also has a restart test. Pixel comparisons and
physical keyboard input remain pending.
