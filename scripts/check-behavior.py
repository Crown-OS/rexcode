#!/usr/bin/env python3
"""Run focused upstream examples and the related local regression tests."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
DESKTOP = ROOT / "crates/rexcode-ui"
# Substrings of upstream test names and their related Rust tests. The assertions
# are independent. Passing these checks does not certify pixel or input parity.
LITERAL_CHECKS = [
    ("the bars follow the host's levels, newest at the trailing edge", "the_newest_level_is_at_the_trailing_edge"),
    ("expanded, the panel takes all of the chat's room", "expanding_hides_the_chats_and_restoring_returns_them_as_they_were"),
    ("expanded in a window too narrow", "an_expanded_panel_asks_only_its_own_least_of_a_narrow_window"),
    ("a message from a listed chat", "a_listed_link_reads_the_current_title_and_opens_on_click"),
    ("a message from a chat that isn't listed", "a_missing_link_keeps_the_sent_title_and_opens_nothing"),
    ("a chat that doesn't come shows", "a_slow_chat_is_blank_and_then_shows_a_skeleton"),
    ("a chat switched to that's here", "a_chat_already_here_opens_without_a_skeleton"),
    ("a comment opens and lands in place", "a_comment_opens_and_lands_in_place"),
    ("a file tab carries its current file", "the_main_draft_takes_the_file_now_open_and_sends_nothing_itself"),
    ("streaming markdown with multi-byte UTF-8", "streamed_multi_byte_text_survives_shifting_syntax"),
    ("fenced code with backslash before multi-byte", "streamed_code_keeps_backslashes_before_multi_byte_text"),
    ("a session's state, title and arrival", "rows_keep_their_identity_through_a_rename_and_an_arrival"),
    ("a launch on the session it was left on", "the_chat_left_on_is_restored_with_the_keys"),
    ("the sidebar opens with Activity", "activity_is_on_by_default_and_the_choice_is_kept"),
    ("another file keeps the header, its shared folders in place", "shared_folders_and_the_name_keep_their_nodes"),
    ("a find in a chip's name never cuts it: still one chip", "find_preserves_one_actionable_file_reference"),
    ("composer place: where it runs leads, a worktree's glyph or a folder, then project › branch", "the_project_and_branch_are_named_and_files_opens"),
    ("the panel opened when the panes would go under their least: the sidebar gives way, and is back as it closes", "dock_makes_room_then_releases_it"),
    ("the window narrowed: the panel gives its width, then the sidebar hides, then the panes narrow; widened, the sidebar's back", "the_sidebar_hides_for_the_panes_and_returns"),
    ("a comment from the files pane is a chip at its line, follows a move, and is sent as the review block", "a_note_follows_its_line_and_is_staged_without_sending"),
    ("Agent places: the sidebar's row and the palette's row carry it", "header_sidebar_and_palette_show_each_chats_own_binding"),
    ("a chat that names no model shows its agent's own, not the last chat's", "labels_come_from_replay_and_keep_unknown_and_default_apart"),
    ("the tabs hold what they say, with their counts, and the search finds by name", "search_narrows_by_name_and_deleting_asks_first"),
    ("Notifications says when this computer's banner settings can't be read, and holds its switches", "switches_persist_across_launches"),
    ("long dropdown: a long list builds only", "saved_model_keys_wrap_to_the_last_of_thousands_and_choose_it"),
    ("long dropdown: the keys round", "saved_model_keys_wrap_to_the_last_of_thousands_and_choose_it"),
    ("long dropdown: ↓ walks", "saved_model_keys_keep_each_row_in_view"),
    ("the search finds a page and a setting", "settings_search_focuses_the_matching_control_without_changing_it"),
    ("Appearance's code font size is kept", "the_editor_and_diff_size_is_saved_independently"),
    ("Appearance's conversation width is a slider", "conversation_width_obeys_home_end_and_survives_restart"),
    ("an accent chosen in Appearance", "choices_apply_at_once_and_survive_a_relaunch"),
    ("a search finds models by their provider", "model_search_finds_providers_and_keeps_namesakes_distinct"),
    ("the keys pick a namesake by its provider", "keys_pick_a_saved_model_and_provider_together"),
    ("on this device, a sent picture shows from its path", "sent_project_pictures_open_in_order_without_fetching_other_links"),
    ("ui.markdown: a picture under words", "a_picture_alone_on_its_line_is_a_block"),
    ("ui.markdown: pictures on consecutive lines", "neighbouring_pictures_are_drawn_as_one_block"),
    ("ui.markdown: a picture among words", "pictures_among_words_are_runs_outside_code"),
    ("find parses as markdown draws", "neighbouring_pictures_are_drawn_as_one_block"),
    ("find counts a paragraph's words", "pictures_are_not_searched_and_no_match_spans_one"),
    ("a reply picture's Copy Path", "opens_moves_copies_and_closes_the_gallery"),
    ("in the lightbox, Copy Path's toast", "opens_moves_copies_and_closes_the_gallery"),
    ("a new chat names the project's current branch", "a_branch_is_read_from_the_project_or_above_it"),
    ("empty projects fold into one row", "the_fold_starts_closed_and_is_kept"),
    ("a project gaining a session", "a_project_leaves_the_fold_with_a_chat_and_returns_without"),
    ("Show → Empty projects off", "empty_projects_can_be_hidden_and_a_search_leaves_them_out"),
    ("the row reads Empty, a stack", "the_fold_stacks_five_and_lists_all_when_open"),
    ("the review's three tabs show the header", "moves_between_tabs_and_files_by_keyboard"),
    ("Tab and ⇧Tab through a long chat", "tabbing_walks_long_virtualized_history_in_order_and_in_view"),
    ("the new page's settings come back after visiting a chat", "picks_in_the_new_chat_dialog_are_kept_when_it_closes"),
    ("the new page's settings, draft and what it carries", "each_project_keeps_its_own_choice_across_launches"),
    ("chimes: your own send", "chimes_your_own_send_never_rings_done"),
    ("chimes: a chat's first turn", "chimes_done_waits_for_the_chat_to_settle"),
    ("chimes: an old row", "chimes_skip_history_and_cancelled_turns"),
    ("chimes: questions and failures", "chimes_failures_ring_at_once_and_only_once"),
    ("chimes: Task completed off", "chimes_completion_off_leaves_failures_ringing"),
    ("a reply's pictures read once each", "finds_local_images_outside_code"),
    ("a picture draws at its own shape", "thumbnails_fit_and_the_cache_is_bounded"),
    ("a picture opens in the lightbox among its tray's", "opens_moves_copies_and_closes_the_gallery"),
    ("a project renames in place", "renames_in_place_with_enter_and_escape"),
    ("a project is removed after a confirm", "removal_asks_first_and_keeps_the_folder"),
    ("the search finds projects by name or folder", "the_search_narrows_the_list_and_says_when_nothing_matches"),
    ("project default: a local repository and a folder", "old_lists_load_and_colors_are_stable"),
    ("a side chat's + attaches files as chips", "a_side_pane_attaches_removes_and_sends_its_own_files"),
    ("the / list scrolls with its lit row", "the_list_scrolls_only_as_far_as_the_chosen_row_needs"),
    ("the @ launcher scrolls with its lit row", "the_file_list_scrolls_with_its_chosen_row_and_a_new_query_starts_at_the_top"),
    ("editor menu: each item is enabled", "only_what_can_be_done_is_enabled"),
    ("editor menu: each item does its action", "editor_menu_selects_copies_and_cuts_the_live_text"),
    ("a break in a list item continues it", "a_break_inside_a_long_draft_keeps_the_caret_in_the_new_item"),
    ("a break in a fenced block is plain", "a_break_over_a_selection_or_in_a_fence_is_plain"),
    ("history arriving above the top of the rows shown", "restoring_corrects_to_the_same_place_in_the_same_message"),
    ("lazy markdown: a long reply that goes on keeps the runs", "settled_blocks_are_kept_and_replaced_text_is_reread"),
    ("Show N more is per innermost group", "a_long_list_shows_more_and_less"),
    ("words: only links exactly as written count", "only_links_written_like_mentions_are_attachments"),
    ("one of Zeron's own picked runs at once", "a_command_runs_from_the_keyboard_and_clears_its_text"),
    ("a folder that's a project already just opens it", "adds_each_folder_once_and_checks_edits"),
    ("MCP: a server added", "the_page_adds_disables_and_removes_a_server"),
    ("a diff's lines are coloured as their language", "colours_code_by_the_files_language"),
    ("a web link: Open where the setting says", "a_web_link_menu_copies_the_address"),
    ("the arrows move between days, Page Down a month", "the_keyboard_picks_a_day_into_the_draft"),
    ("an interface font picked from this computer", "installed_fonts_are_searched_applied_and_kept"),
    ("a font chosen but no longer installed", "a_font_that_is_no_longer_installed_is_still_named"),
    ("side by side pairs what was taken out", "pairs_removed_with_added_lines_side_by_side"),
    ("Show source and Show diagram swap", "source_and_diagram_swap"),
    ("a fence being written is told from one that has closed", "a_mermaid_fence_is_code_until_it_closes"),
    ("a reply's display math is drawn", "a_formula_is_labelled_with_its_tex_and_the_rest_shows_as_written"),
    ("a queued row comes off a side chat's queue", "queued_messages_are_edited_and_removed"),
    ("a folder joining the stack leaves the one there the same node", "expands_and_collapses_a_folder_in_the_tree"),
    ("mid-scroll, back after a relaunch", "mid_scroll_survives_restart_and_other_windows"),
    ("a pick replaces the whole token, caret at its end", "completing_inside_a_token_leaves_the_next_mention_intact"),
    ("@ lists the session's files as it's typed", "a_file_mention_is_completed_as_a_link_without_sending"),
    ("a file mention link escapes its name", "completion_replaces_the_word_with_an_encoded_link"),
    ("1. put away with Escape, typed further", "escape_keeps_the_file_list_away_until_another_mention"),
    ("held alone shows the first nine rows", "jumps_follow_the_list_past_folds_and_stop_at_nine"),
    ("a file deleted on disk under unsaved edits", "a_removed_file_keeps_its_text_and_can_be_made_again"),
    ("a streaming reply grows in place, earlier rows untouched", "transcript_changes_copy_only_what_differs"),
    ("each chat keeps where it was read", "a_chat_follows_until_scrolled_away_and_chats_are_independent"),
    ("drafts, models and sends stay with their chat", "six_chats_keep_their_own_drafts_and_turns"),
    ("a session's transcript shows from its end", "six_visible_panes_follow_ten_thousand_messages_each"),
    ("a message typed in a session goes to it", "creates_a_chat_sends_and_offers_interrupt"),
    ("Activity: a chat that starts working folds into Working", "working_chats_fold_but_keep_the_selected_one"),
    ("a reply's file links and a prompt's mention open", "a_reply_link_opens_the_project_file"),
    ("composer geometry: natural height is distinct", "the_field_grows_with_its_lines_up_to_a_cap"),
    ("relative, absolute and file:// links resolve inside", "resolves_project_paths_and_line_forms"),
    ("paths decode once; unsafe decodes", "rejects_unsafe_outside_and_unfileshaped_destinations"),
    ("the palette opening a chat gives its composer the keys", "going_to_a_chat_focuses_its_composer"),
    ("composer geometry: expansion and contraction have distinct", "a_line_break_or_a_long_line_expands_with_hysteresis"),
    ("Autosave saves a moment after the typing stops", "autosave_is_opt_in_and_waits_for_typing_to_stop"),
    ("a long group shows five", "a_long_list_shows_more_and_less"),
    ("Jump to latest keeps the focus on the pane", "each_pane_jumps_to_its_latest_and_takes_the_keyboard"),
    ("a stand-in is the same every time", "stand_ins_are_stable_as_long_and_keep_separators"),
    ("a click shows that one address", "a_switch_reveals_one_address_and_hides_it_again"),
    ("a draft taken in one chat is put back in another whole", "a_moved_draft_takes_its_chips"),
    ("a chat attached in the composer is a card", "attaches_a_chat_sends_its_link_and_follows_it"),
    ("of five, the stack shows its four", "bounded_and_only_shown_toasts_expire"),
    ("a running timer always shows its seconds", "running_timer_always_shows_seconds"),
    ("a draft put back over words already there", "draft_transfer_preserves_the_destination_through_semantic_actions"),
    ("acronym, scattered, and long non-matching queries", "queries_rank_prefixes_words_substrings_then_scattered_letters"),
    ("a reply parsed as it grows", "streaming_matches_reading_the_whole_reply"),
    ("a narrow pane opens a file", "narrow_shows_one_pane_at_a_time"),
    ("a file made or deleted on disk", "outside_changes_reach_the_listing"),
    ("a file changed on disk under unsaved edits", "an_outside_change_under_edits_keeps_them_and_conflicts"),
    ("a hunk's header says the code", "numbers_hunk_lines_and_separates_the_context"),
    ("Back goes more than 100 places back", "back_reaches_the_start_after_more_than_a_hundred_moves"),
    ("the Running tray stays folded", "lists_working_chats_jumps_and_interrupts_in_place"),
    ("a chat scrolled up comes back to the same message", "restoring_corrects_to_the_same_place_in_the_same_message"),
    ("a match far up a long reply is found", "a_match_after_many_short_paragraphs_is_placed_in_its_own_block"),
    ("a control pressed does its own thing", "ctrl_l_and_blank_room_focus_the_composer_but_its_buttons_do_not"),
    ("a relaunch opens the session viewed last", "tab_order_and_active_chat_survive_restarts"),
    ("a side chat opens as a tab with its transcript", "two_panes_stream_send_and_interrupt_independently"),
    ("Appearance: text is thin until Heavier text is on", "choices_apply_at_once_and_survive_a_relaunch"),
    ("chart: grouped bars keep their height", "hovering_names_the_values_without_moving_the_plot"),
    ("table: short columns keep to one line", "columns_follow_their_widest_cell_within_limits"),
    ("the search narrows the rows, and says when nothing matches", "filters_by_title_and_clears"),
    ("resizing across the width keeps the file", "resizing_restores_the_wide_choice_and_closes_the_narrow_tree"),
]

# A declaration can yield multiple behaviors. These belong to the expanded
# inventory only, but the runner exercises each one on every invocation.
TEMPLATE_CHECKS = [
    ("tabs attach to the main composer", "the_main_draft_combines_an_open_file_and_a_side_chat"),
    ("tabs attach to the side composer", "a_side_draft_takes_the_open_file_and_a_shown_chat"),
]
CHECKS = LITERAL_CHECKS + TEMPLATE_CHECKS


def run(command, directory, env, timeout=180):
    result = subprocess.run(command, cwd=directory, env=env, text=True,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                            timeout=timeout, check=False)
    if result.returncode:
        raise RuntimeError(result.stdout[-2000:])
    return result.stdout


def run_desktop():
    # Pass all filters to libtest together. Starting Cargo for each pair
    # repeated dependency resolution and launched every test binary each time.
    with tempfile.TemporaryDirectory(prefix="rexcode-desktop-") as profile:
        env = dict(os.environ, CROWN_CONFIG_DIR=profile)
        tests = [test for _, test in CHECKS]
        return run(["cargo", "test", "--locked", "--offline", "--", *tests], DESKTOP, env, timeout=900)


def check(reference, runner, title, test, output):
    with tempfile.TemporaryDirectory(prefix="rexcode-reference-") as profile:
        env = dict(HOME=profile, XDG_RUNTIME_DIR=profile, PATH="/usr/bin:/bin",
                   LANG="C.UTF-8", XDG_STATE_HOME=profile + "/state",
                   XDG_CONFIG_HOME=profile + "/config", XDG_CACHE_HOME=profile + "/cache")
        result = run([runner, "test", "ui", title], reference / "apps/zgx", env)
        if not re.search(r"^1 passed, 0 failed$", result, re.M):
            raise RuntimeError(f"Expected one upstream case for {title!r}\n{result[-500:]}")
        if len(re.findall(r"^test (?:.*::)?" + re.escape(test) + r" \.\.\. ok$", output, re.M)) != 1:
            raise RuntimeError(f"Expected one Rust case for {test!r}\n{output[-500:]}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--zgx", required=True, type=Path, help="trusted local zgx executable")
    parser.add_argument("--reference", type=Path, default=ROOT.parent / "zeron")
    parser.add_argument("--jobs", type=int, choices=range(1, 9), default=2,
                        help="maximum concurrent Zeron processes (default 2)")
    args = parser.parse_args()
    reference = args.reference.resolve()
    subprocess.run([sys.executable, ROOT / "scripts/check-reference.py", reference], check=True)
    output = run_desktop()
    runner = args.zgx.resolve(strict=True)

    def compare(pair):
        title, test = pair
        try:
            check(reference, runner, title, test, output)
        except (RuntimeError, subprocess.TimeoutExpired, OSError) as error:
            return str(error)
        return None

    failed = 0
    # Each example has a private profile. Keep the evidence in declaration order
    # even when a slow rendering test completes after its neighbours.
    with ThreadPoolExecutor(max_workers=args.jobs) as pool:
        for (title, test), error in zip(CHECKS, pool.map(compare, CHECKS), strict=True):
            if error is None:
                print(f"ok  {test}  [{title}]", flush=True)
            else:
                print(f"FAILED  {test}  [{title}]\n{error}", file=sys.stderr)
                failed += 1
    print(f"{len(CHECKS) - failed}/{len(CHECKS)} behavior checks passed")
    return int(bool(failed))


if __name__ == "__main__":
    sys.exit(main())
