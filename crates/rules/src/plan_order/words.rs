//! Every sentence about the order of plans, once: a constant for the code here, and a
//! [`Template`] for the generated lists.
//!
//! `{name}` and `{names}` are filled with names of plans, `{who}` with a person as in the file
//! (`@Luis`), `{what}` with what a person does, `{n}` with a number.

use crate::words::Template;

macro_rules! constants {
    ($($name:ident $text:literal, $doc:literal;)+) => {
        $(#[doc = $doc] pub const $name: &str = $text;)+
    };
}

macro_rules! sentences {
    ($($name:ident $key:literal $text:literal, $doc:literal;)+) => {
        constants! { $($name $text, $doc;)+ }

        pub(crate) fn templates() -> Vec<Template> {
            vec![$(Template { name: $key, text: $name, doc: $doc }),+]
        }
    };
}

sentences! {
    // Names and numbers.
    NAME_WITH_FILE "plan_name_with_file" "{title} ({file})", "The name of a plan when another one of its project has the same title; {file} is its file's name, or its path when that is the same too";
    ONE_OF "plan_one_of" "{name} ({n} of {all})", "The name of a wait when another one of the same plan has it too";
    TWO_NAMES "plan_two_names" "{a} and {b}", "Two names in a sentence";
    MORE_NAMES "plan_more_names" "{a}, {b} and {n} more", "Three names or more in a sentence";
    STEPS_DONE "plan_steps_done" "{done} of {total} done", "How far a plan is";
    PLANS_ONE "plan_count_one" "1 plan", "How many plans there are: one";
    PLANS_MANY "plan_count_many" "{n} plans", "How many plans there are";
    NEEDS_YOU_ONE "plan_needs_you_one" "1 needs you", "How many plans need the person: one";
    NEED_YOU_MANY "plan_need_you_many" "{n} need you", "How many plans need the person";
    COUNT_IN_PROGRESS "plan_count_in_progress" "{n} in progress", "How many plans are in progress";
    COUNT_CAN_START "plan_count_can_start" "{n} can start", "How many plans can start; also the button of the header";
    COUNT_CAN_START_SPOKEN "plan_count_can_start_spoken" "{n} can start. Go to them.", "What a screen reader reads for that button";
    WAITS_ONE "plan_waits_one" "1 waits", "How many parts of a plan wait: one";
    WAIT_MANY "plan_wait_many" "{n} wait", "How many parts of a plan wait";
    COUNT_NOT_STARTED "plan_count_not_started" "{n} not started", "How many parts of a plan have steps, in a project without an order";
    COUNT_NO_STEPS "plan_count_no_steps" "{n} with no steps", "How many parts of a plan have no steps and no lines of their own";
    COUNT_DONE "plan_count_done" "{n} done", "How many parts of a plan are done";

    // The words behind a group's title.
    NEITHER_WAITS "plan_neither_waits" "Neither waits for the other.", "In progress and Can start: two plans of one project with an order, and no open wait for a plan";
    NONE_WAITS "plan_none_waits" "None waits for another.", "The same for three plans or more";
    ONE_WAITS "plan_one_waits" "1 waits for another plan.", "In progress: one of the plans or of their parts waits for a plan";
    MANY_WAIT "plan_many_wait" "{n} wait for other plans.", "In progress: so many of the plans and of their parts wait for a plan";
    NOTHING_NOW "plan_nothing_now" "Nothing now.", "Can start, when no plan can";
    IN_A_CIRCLE "plan_in_a_circle" "Some wait for each other. Choose which goes first.", "Waits, when plans wait for each other; a warning";
    NO_ORDER_ONE "plan_no_order_one" "No order written, so rondun can’t tell if it can start.", "Not started beside Can start: one plan";
    NO_ORDER_MANY "plan_no_order_many" "No order written, so rondun can’t tell if they can start.", "Not started beside Can start: several plans";
    HEADING_SPOKEN "plan_heading_spoken" "{group}, {plans}.", "What a screen reader reads for a group's title, before the words behind it; {plans} is plan_count_one or plan_count_many";

    // What a plan waits for.
    WAITS_FOR_YOU "plan_waits_for_you" "Waits for you: {what}", "A plan that waits for something its reader does";
    WAITS_FOR_PERSON "plan_waits_for_person" "Waits for {who}: {what}", "A plan that waits for something another person does";
    AND_FOR "plan_and_for" ", and for {names}", "Behind a wait for a person or for words: the plans it waits for too";
    WAITS_FOR_PRIVATE_OF "plan_waits_for_private_of" "Waits for {who}: a private plan", "A plan that waits for one that only {who} can see; never its title or its path";
    WAITS_FOR_PRIVATE "plan_waits_for_private" "Waits for a private plan", "The same when nobody says whose it is";
    WAITS_FOR_YOUR_PRIVATE "plan_waits_for_your_private" "Waits for your private plan", "A shared plan that names a private plan of its reader";
    WAITS_FOR_SEVERAL "plan_waits_for_several" "Waits for {file}, but {n} plans have this name", "The file gives a name without a folder, and it fits several plans";
    WAITS_FOR_NOTHING_SAID "plan_waits_for_nothing_said" "Waits for something, but the line is empty", "A line with nothing behind its colon";
    WAITS_FOR "plan_waits_for" "Waits for {names}", "A plan that waits for plans that have not begun, for several, or for words that name no plan";
    WAITS_FOR_BEGUN "plan_waits_for_begun" "Waits for {name}, {far}", "A plan that waits for one that has begun; {far} is plan_steps_done or plan_in_progress";
    SOMETHING "plan_something" "something", "The name of a wait whose line is empty, for the menu and the line after a change: Remove wait for something";
    IN_PROGRESS "plan_in_progress" "in progress", "How far a plan is that has begun with no step done";
    WHICH_WAITS_FOR_THIS "plan_which_waits_for_this" ", which waits for this one", "Behind the plan that closes a circle; a warning";
    WHICH_WAITS_FOR_PART "plan_which_waits_for_part" ", which waits for a part of this one", "The same through a part; a warning";
    SHOULD_WAIT "plan_should_wait" "Should wait for {path}, which is not there", "The plan it names is not there, and holds nothing back; a warning";
    WAITS_WITH "plan_waits_with" "Waits with {name}", "A part that waits only because its whole does";
    PART_OF "plan_part_of" "Part of {name}", "A part that waits for nothing";
    IS_DONE "plan_is_done" "{name} is done", "A plan that can start, by the last plan it waited for";
    THING_IS_DONE "plan_thing_is_done" "Done: {what}", "A plan that can start, by what a person did last";
    MARKED_DONE_ON "plan_marked_done_on" "Marked done on {day}", "A plan without steps that a person marked done; {day} like 24 December";

    // The lines under a plan.
    BEGUN_THOUGH "plan_begun_though" "Begun, though it {waits}", "A plan that has begun and waits; {waits} is the sentence of the wait, in small letters";
    ONE_PART "plan_one_part" "Part: {part}", "The part of a plan";
    PARTS "plan_parts" "Parts: {parts}", "The parts of a plan: up to three by name, more by numbers";
    PART_STATE "plan_part_state" "{name} ({state})", "One part and where it stands";
    PART_DONE "plan_part_done" "done", "Where a part stands: done";
    WORKED_ON_NOW "plan_worked_on_now" "worked on now", "Where a part stands: a session of its reader works on it";
    WORKS_ON_IT "plan_works_on_it" "{who} works on it", "Where a part stands: a session of {who} works on it";
    PART_CAN_START "plan_part_can_start" "can start", "Where a part stands: it can start";
    AFTER_THIS "plan_after_this" "After this: {names}", "The plans that wait for this one";
    AFTER_THIS_MORE "plan_after_this_more" "After this: {names}, then {n} more", "The same, when {n} more come behind those";
    NAMES_ITSELF "plan_names_itself" "It names itself; that line is ignored", "plan_order::Note::Itself, a warning";
    WHOLE_AND_PART "plan_whole_and_part" "A plan and its part don’t wait for each other; that line is ignored", "plan_order::Note::WholeAndPart, a warning";
    NAMES_PRIVATE "plan_names_private" "Everyone who gets this file can read the name of your private plan.", "plan_order::Note::NamesPrivate, a warning";

    // The box of the opened plan.
    BOX_WAITS_FOR "plan_box_waits_for" "Waits for", "The box of an opened plan: what it waits for";
    BOX_BESIDE "plan_box_beside" "Beside it", "The box: what is in progress in its project and neither waits for the other";
    BOX_AFTER "plan_box_after" "After this", "The box: what waits for it";
    BOX_PART "plan_box_part" "Part", "The box: its one part";
    BOX_PARTS "plan_box_parts" "Parts", "The box: its parts";
    BOX_PART_OF "plan_box_part_of" "Part of", "The box: its whole";
    STATE_FAR "plan_state_far" "{group}, {far}", "plan_order::state: the group a plan stands in, and plan_steps_done";
    FIRST "plan_first" "First {names}", "What goes before the plan it waits for; the names stand behind each other with plan_then";
    THEN "plan_then" ", then ", "Between two names of plan_first";
    IT_WAITS_FOR_THIS "plan_it_waits_for_this" "It waits for this one.", "Under a plan that closes a circle; a warning";
    IT_WAITS_FOR_PART "plan_it_waits_for_part" "It waits for a part of this one.", "The same through a part; a warning";
    BOX_YOU "plan_box_you" "You: {what}", "Something its reader does";
    BOX_PERSON "plan_box_person" "{who}: {what}", "Something another person does";
    BOX_PRIVATE_OF "plan_box_private_of" "{who}: a private plan", "A plan that only {who} can see";
    ONLY_THEY_SEE "plan_only_they_see" "Only {name} can see that plan and say when it is done.", "Under plan_box_private_of; {name} is the person without the @";
    BOX_YOUR_PRIVATE "plan_box_your_private" "Your private plan", "A private plan of its reader, named by a shared one";
    BOX_PRIVATE "plan_box_private" "A private plan", "A private plan, and nobody says whose";
    BOX_SEVERAL "plan_box_several" "{n} plans have this name.", "Under a name that fits several plans";
    BOX_EMPTY "plan_box_empty" "The line is empty.", "In the place of a wait with nothing behind the colon";
    BOX_NOT_THERE "plan_box_not_there" "It is not there.", "Under the path of a plan that is not there; a warning";
    AND_MORE "plan_and_more" "and {n} more", "Behind three names of plan_box_beside, or behind what an answer of a tool names";
    SAME_FILES "plan_same_files" "rondun can’t tell whether they change the same files.", "Under the names of plan_box_beside";
    GOES_WITH_IT "plan_goes_with_it" "It goes with that plan and has no start of its own.", "Under the whole of a part without steps";
    WAITS_WITH_IT "plan_waits_with_it" "It waits with that plan.", "Under the whole of a part that waits only because the whole does";

    // Buttons and the menu.
    START "plan_start" "Start", "The button of a plan that can start";
    CONTINUE "plan_continue" "Continue", "The button of a plan that has begun and that nobody works on";
    CONTINUE_SPOKEN "plan_continue_spoken" "Continue {name} in a new {tool} session", "What a screen reader reads for it";
    I_DID_IT "plan_i_did_it" "I did it", "The button of a plan that waits for its reader";
    I_DID_IT_SPOKEN "plan_i_did_it_spoken" "I did it: {what}", "What a screen reader reads for it";
    DO_THIS_FIRST "plan_do_this_first" "Do this first", "The button of a plan in a circle: takes away the wait that its sentence names";
    DO_THIS_FIRST_SPOKEN "plan_do_this_first_spoken" "Do this first: {name}. Takes away its wait for {other}.", "What a screen reader reads for it";
    MORE_FOR "plan_more_for" "More for {name}", "What a screen reader reads for the menu's button";
    OPEN_PLAN "plan_open" "Open plan", "The menu, and the button of a line that says a change was not saved";
    ADD_A_WAIT "plan_add_a_wait" "Add a wait…", "The menu: opens the picker plan_wait_question";
    MAKE_PART_OF "plan_make_part_of" "Make it part of…", "The menu: opens the picker plan_part_question; not on a plan that has parts";
    REMOVE_WAIT_FOR "plan_remove_wait_for" "Remove wait for {name}", "The menu: one line for each wait; {name} is WaitToEnd::name";
    REMOVE_FROM "plan_remove_from" "Remove from {name}", "The menu of a part; {name} is its whole";
    START_ANYWAY "plan_start_anyway" "Start anyway", "The menu of a plan that waits and that nobody works on";
    MARK_DONE "plan_mark_done" "Mark done", "The menu of a plan without steps";
    NOT_DONE_AFTER_ALL "plan_not_done_after_all" "Not done after all", "The menu of a plan that was marked done";
    REMOVE_WAIT "plan_remove_wait" "Remove wait", "The box: the button of one wait";
    REMOVE "plan_remove" "Remove", "The box: the button beside its whole";

    // The picker.
    WAIT_QUESTION "plan_wait_question" "What must be done first?", "The picker for a wait";
    WAIT_QUESTION_FOR "plan_wait_question_for" "{name} waits for…", "Under plan_wait_question";
    PART_QUESTION "plan_part_question" "Which plan does it belong to?", "The picker for the whole";
    PART_QUESTION_FOR "plan_part_question_for" "{name} is part of…", "Under plan_part_question";
    SEARCH_PLANS "plan_search" "Search plans…", "The picker's field";
    NO_PLAN_FOUND "plan_none_found" "No plan has this name.", "The picker, when the search finds nothing";
    A_PERSON_DOES "plan_a_person_does" "Something a person does…", "The last line of the picker for a wait";
    WHO "plan_who" "Who", "The field after plan_a_person_does: plan_you or a teammate";
    YOU "plan_you" "You", "The first choice of plan_who";
    WHAT "plan_what" "What", "The field after plan_a_person_does: what that person does";
    CANT_BE_CHOSEN "plan_cant_be_chosen" "{name}. Can’t be chosen: {why}.", "What a screen reader reads for a line of the picker that can't be chosen; {why} in small letters";

    // Why a plan can't be chosen: plan_order::WhyNot.
    IS_THIS_PLAN "plan_is_this_plan" "It is this plan", "WhyNot::ThisPlan";
    IS_PART_OF_THIS "plan_is_part_of_this" "It is a part of this plan", "WhyNot::PartOfThis";
    HAS_PARTS "plan_has_parts" "This plan has parts of its own", "WhyNot::HasParts: a plan with parts is no part";
    IS_A_PART "plan_is_a_part" "It is a part itself", "WhyNot::IsPart: a part has no parts";
    THIS_IS_PART_OF_IT "plan_this_is_part_of_it" "This plan is a part of it", "WhyNot::ThisIsPartOfIt";
    IS_DONE_ALREADY "plan_is_done_already" "It is done already", "WhyNot::Done";
    GOES_WITH "plan_goes_with" "It goes with {name}", "WhyNot::GoesWith: a part without steps; {name} is its whole. Also for a plan that stays done with its whole";
    WAITS_FOR_IT "plan_waits_for_it" "Already waits for it", "WhyNot::WaitsForIt";
    WAITS_FOR_THIS "plan_waits_for_this" "Already waits for this one", "WhyNot::WaitsForThis: it would close a circle";
    ONLY_YOU_SEE "plan_only_you_see" "Only you can see it", "WhyNot::OnlyYou: a shared plan can't name a private one";
    IN_ANOTHER_PROJECT "plan_in_another_project" "It is in another project", "WhyNot::OtherProject";
    NOT_IN_PLANS "plan_not_in_plans" "It is not in a folder plans", "WhyNot::NoPlan: a file that no line can mean";
    FITS_NO_LINE "plan_fits_no_line" "Its name can’t stand in a line", "WhyNot::NoLine: read back, the line would mean something else";
    THIS_IS_DONE "plan_this_is_done" "This plan is done", "WhyNot::ThisIsDone: it waits for nothing more, and needs no mark";
    STEPS_SAY_DONE "plan_steps_say_done" "This plan has steps: they say when it is done", "WhyNot::StepsSayDone: a plan with steps is not marked by hand";
    PARTS_ARE_DONE "plan_parts_are_done" "All its parts are done", "WhyNot::PartsAreDone: it stays done without its mark";
    NEEDS_A_NAME "plan_needs_a_name" "A shared plan needs the name of the person who does it", "WhyNot::NoName";
    NO_PRIVATE_NAME "plan_no_private_name" "A shared plan can’t name a private one", "WhyNot::OnlyYou, where no plan was picked";
    WHY_IT_CANT "plan_why_it_cant" "{name}: {why}.", "WhyNot::refusal, the sentence with the plan that was picked; {why} in small letters";

    // The line after a change.
    NOW_WAITS "plan_now_waits" "{name} now waits for {other}.", "Asked::saved: {other} is a plan's name, plan_you_do or plan_box_person";
    YOU_DO "plan_you_do" "you: {what}", "Asked::other for something its reader does";
    NO_LONGER_WAITS "plan_no_longer_waits" "{name} no longer waits for {other}.", "Asked::saved: a wait was taken away";
    NOW_PART "plan_now_part" "{name} is now part of {other}.", "Asked::saved: it has a whole";
    NO_LONGER_PART "plan_no_longer_part" "{name} is no longer part of {other}.", "Asked::saved: it left its whole";
    NOW_DONE "plan_now_done" "{name} is marked done.", "Asked::saved: a person marked it done";
    NOT_DONE "plan_not_done" "{name} is not done after all.", "Asked::saved: that was taken back";
    THING_DONE "plan_thing_done" "Done: {other}.", "Asked::saved: {other} is what the person did";
    CAN_START_NOW "plan_can_start_now" "{names} can start.", "Behind plan_thing_done or plan_now_done: one or two plans that can start now";
    MANY_CAN_START "plan_many_can_start" "{n} plans can start.", "The same for three plans or more";
    STILL_WAITS "plan_still_waits" "{name} still waits for {other}.", "Behind plan_thing_done: what else the plan waits for";
    NOT_SAVED "plan_not_saved" "Not saved: {wanted}. {why}", "Asked::not_saved: {wanted} is one of plan_wanted_*, {why} a whole sentence";
    WANTED_WAIT "plan_wanted_wait" "{name} waits for {other}", "Behind plan_not_saved: a wait";
    WANTED_NO_WAIT "plan_wanted_no_wait" "{name} no longer waits for {other}", "Behind plan_not_saved: no wait";
    WANTED_PART "plan_wanted_part" "{name} is part of {other}", "Behind plan_not_saved: a whole";
    WANTED_NO_PART "plan_wanted_no_part" "{name} is no longer part of {other}", "Behind plan_not_saved: no whole";
    WANTED_DONE "plan_wanted_done" "{name} is done", "Behind plan_not_saved: a plan marked done, or what a person did";
    WANTED_NOT_DONE "plan_wanted_not_done" "{name} is not done", "Behind plan_not_saved: a plan that is not done after all";

    // Why a change was not saved.
    CHANGED_AT "plan_changed_at" "The plan was changed at {time}.", "The file is not the one the person saw; {time} is HH:MM";
    CANT_BE_WRITTEN "plan_cant_be_written" "The file can’t be written.", "The disk refuses";
    MOVED_OR_RENAMED "plan_moved_or_renamed" "This plan was moved or renamed.", "The plan's file is gone";
    PICKED_IS_GONE "plan_picked_is_gone" "The plan you picked is no longer there.", "The other plan's file is gone";
    NOT_ON_THIS_COMPUTER "plan_not_on_this_computer" "This plan’s file is not on this computer.", "The team has the file, this machine does not";
    NOT_A_PLAN "plan_not_a_plan" "This file is not a plan.", "It is not a Markdown file in a folder plans";
    NOT_TEXT "plan_not_text" "This file is not text.", "Its bytes are not UTF-8";
    SAVED_BY_SESSION "plan_saved_by_session" "A session saves this plan by itself, so its order can’t be written here.", "The file is a session's own copy of its plan";
    ONE_LINE_ONLY "plan_one_line_only" "Write what must be done in one line of at most 200 characters.", "What a person does is empty, too long, or not one line";
    NOT_READ_BACK "plan_not_read_back" "rondun would read that line as something else. Write it in other words.", "The changed text would not say what was asked";
    ONLY_A_PERSON "plan_only_a_person" "An agent writes these lines in the plan's file.", "An agent asked for a change that only a person makes here";
}

// What an agent is told of the text it saved: the answer of sync_file_write and of `rondun files
// put` ([`super::told`]). No screen shows these, so the lists have none of them. Names come from
// files that others may have written: fill with `Sentence::of`, and read with `Sentence::quoted`.
// `ITS_OWNER` and `HAS_IT_OPEN` are for the list of files ([`super::listed`]): the rest of its words
// are those of the screen.
constants! {
    TOLD_WAITS "It {waits}.", "A new wait; {waits} is its sentence, in small letters";
    TOLD_OWNER "It waits for the owner of the plan: {what}. Don't do it yourself.", "A new wait for the person whose plan it is";
    TOLD_WORDS "It waits for the words {what}, not for a plan or a person. A plan is written as its path (`plans/….md`), a person as `@name: what they do`.", "A new wait for words";
    TOLD_WORDS_OWN "It waits for the words {what}, not for a plan or a person. A plan is written as its path (`plans/….md`), your person as `the owner: what they do`, anybody else as `@name: what they do`.", "The same in a private plan, where the owner is known";
    TOLD_OTHER_WORDS "`{words}:` is not read. Write `{line}:` {paths} in its place, under the title.", "A line that says it in other words, as `Depends on:`; {paths} are all that it names, with commas";
    TOLD_OTHER_PRIVATE "`{words}:` is not read. A wait for a private plan is written `Waits for: @name: a private plan`, with the first name of the person whose plan it is.", "The same in a shared plan, with the path of a private one";
    TOLD_NO_PLAN "{line} counts for nothing in this file. Such a line is read only in a file under `plans/` or `personal/plans/`.", "A line of the order in a file that is no plan";
    TOLD_BEGUN "This plan has begun already, so what it waits for does not hold it back.", "A new wait in a plan with a step done or in progress";
    TOLD_OVER "{name} is done already, so the plan does not wait for it.", "A new wait for a plan that is done";
    TOLD_EMPTY "A line `Waits for:` is empty, so the plan waits for something that nobody knows. Write what it waits for behind the colon, one line for each thing.", "A line with nothing behind its colon, as with a list below it";
    TOLD_NAME_THEM "Nobody knows who the owner of a shared plan is. Name the person: `Waits for: @name: …`.", "`the owner:` in a shared plan";
    TOLD_SEVERAL "{n} plans are called {file}: write the whole path.", "A name that fits several plans";
    TOLD_NOT_THERE "{path} is not among the plans of this project on this machine, so the plan does not wait for it until it is there.", "The plan it names is not there";
    TOLD_CIRCLE "These wait for each other: {names}. One must go first: take its wait away.", "A circle";
    TOLD_NOTHING_BESIDE "`Waits for: nothing` does not count beside another wait.", "Both stand in the text";
    TOLD_PART "It is part of {name}.", "A new whole";
    TOLD_PART_WAITS "It is part of {name}, which {waits}, so it waits too.", "A new whole that waits and has not begun; {waits} is its sentence, in small letters";
    TOLD_ITS_OWNER "waits for its owner: {what}", "Inside TOLD_PART_WAITS: the person whose plan that is does something";
    ITS_OWNER "its owner", "In the list of files: the person whose agent reads it, where the screen says \"you\"";
    HAS_IT_OPEN "{group}; a session has it open", "In the list of files: a plan with no step done or in progress that a session wrote or read last; {group} is where it stands without that session";
    TOLD_NO_WHOLE "`Part of:` {written} is not the path of a plan here, so the line counts for nothing.", "A line Part of: that names no plan";
    TOLD_WHOLE_IS_PART "`Part of:` {written} counts for nothing: that plan is a part of this one.", "Two plans that say they are parts of each other";
    TOLD_DONE_DAY "A line `Done:` counts for nothing without a day. It says that the whole plan is finished, as in `Done: 2026-12-24`.", "A line Done: without a day";
    TOLD_DONE_STEPS "`Done:` is ignored: the plan has steps, and {done} of {total} are done.", "A line Done: in a plan with steps";
    TOLD_OUT_OF_PLACE "{line} counts for nothing there. Such a line stands under the title, before the next heading, and not in a block of code.", "A line of the order that is not read";
    TOLD_GONE "The text no longer says `Waits for:` {written}. If the plan still waits, write the line again.", "A wait of the old text is gone";
    TOLD_PERSON_GONE "The text no longer says `Waits for:` {written}. Only a person ends this wait: if nobody told you that it is over, write the line again.", "A wait for a person is gone";
    TOLD_PRIVATE_GONE "The text no longer waits for a private plan. If it still does, write `Waits for: @name: a private plan`, with the first name of the person whose plan it is.", "A shared plan named a private one, and does not any more";
    TOLD_NAMES_PRIVATE "Everyone who gets this file can read the name of your person's private plan. In its place write `Waits for: @name: a private plan`, with your person's first name.", "A shared plan names a private one, as it did before";
    TOLD_PRIVATE_REFUSED "Not saved: a shared plan can't name a private one, and {name} is one. Leave it out. A wait for it is written `Waits for: @name: a private plan`, with the first name of the person whose plan it is.", "Refuses a new line that names a private plan";
}
