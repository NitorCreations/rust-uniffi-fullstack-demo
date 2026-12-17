//! State machine property test for the offline queue.
//!
//! Random sequences of user actions, sync results, and app restarts run against a real store on disk
//! and against a simple model of what the store should hold. Both must agree after every step.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::sync::Arc;
use std::time::SystemTime;

use proptest::prelude::*;
use proptest::sample::select;
use proptest_state_machine::{ReferenceStateMachine, StateMachineTest, prop_state_machine};
use tempfile::TempDir;
use uuid::Uuid;

use crate::offline::{LocalDraft, OfflineError, OfflineStore, PendingSave};
use crate::{EntryAudioEdit, EntryDraft, EntryPhotoEdit, LogEntry, new_entry_id};

/// Small enough that random sequences fill the queue.
const QUEUE_LIMIT: usize = 4;
/// Notes that are already saved when a sequence starts.
const SAVED_NOTES: u32 = 3;
const JPEG: &[u8] = include_bytes!("../../../backend/tests/fixtures/photos/red.jpg");

/// The store under test, with the directory that it reopens after a restart.
struct OpenStore {
    directory: TempDir,
    store: Arc<OfflineStore>,
}

/// What the store should hold.
#[derive(Debug, Clone, Default)]
struct Model {
    queue: Vec<ModelSave>,
    /// Unfinished drafts by note, where `None` is the new-note editor.
    drafts: BTreeMap<Option<u32>, String>,
    /// Titles of the cached notes.
    cached: BTreeMap<u32, String>,
    /// The number that the next note to be created on the server gets.
    next_note: u32,
    /// The result that the last action should have had.
    outcome: Outcome,
}

/// A queued save or delete.
/// The store picks the request ID of a delete, so actions and checks refer to a save by its queue position.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ModelSave {
    note: Option<u32>,
    title: String,
    base_revision: Option<u64>,
    photos: usize,
    delete: bool,
    conflicted: bool,
}

/// The content of a new save.
#[derive(Debug, Clone)]
struct Content {
    title: String,
    photos: usize,
}

struct OfflineQueue;

#[derive(Debug, Clone)]
enum Action {
    /// Type in the editor of a note, or of a new one.
    SaveDraft { note: Option<u32>, title: String },
    /// Throw the unfinished draft away.
    RemoveDraft { note: Option<u32> },
    /// Submit a new note or an edit.
    Save {
        note: Option<u32>,
        content: Content,
        revision: u64,
    },
    /// Delete a saved note.
    Delete { note: u32, revision: Option<u64> },
    /// Discard one queued save.
    DiscardSave { position: usize },
    /// Replace a queued save after reviewing it, as an edit of the same note or as a new note.
    Review {
        position: usize,
        as_new_note: bool,
        content: Content,
        revision: u64,
    },
    /// The server accepted a queued save.
    Confirmed { position: usize },
    /// The server refused a queued save, because the note has changed.
    Conflicted { position: usize },
    /// Close the app and open it again.
    Restart,
    /// Remove everything, as after deleting the account.
    DiscardAll,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Outcome {
    #[default]
    Done,
    Invalid,
    AlreadyPending,
    QueueFull,
}

impl OpenStore {
    fn open(directory: TempDir) -> Self {
        let store = OfflineStore::new_local(directory.path().to_str().unwrap()).unwrap();
        store.limit_pending(QUEUE_LIMIT);
        Self { directory, store }
    }

    fn request_id(&self, position: usize) -> String {
        self.store.pending_metadata().unwrap().remove(position).request_id
    }
}

impl Model {
    fn delete_is_queued(&self, note: u32) -> bool {
        self.queue.iter().any(|save| save.delete && save.note == Some(note))
    }

    fn save(&mut self, note: Option<u32>, content: &Content, revision: u64) -> Outcome {
        if content.title.trim().is_empty() {
            return Outcome::Invalid;
        }
        if note.is_some() && self.queue.iter().any(|save| save.note == note) {
            return Outcome::AlreadyPending;
        }
        if self.queue.len() >= QUEUE_LIMIT {
            return Outcome::QueueFull;
        }
        self.drafts.remove(&note);
        self.queue.push(ModelSave::new(note, content, revision));
        Outcome::Done
    }

    fn delete(&mut self, note: u32, revision: Option<u64>) -> Outcome {
        if self.delete_is_queued(note) {
            return Outcome::AlreadyPending;
        }
        let edit = self.queue.iter().position(|save| save.note == Some(note));
        if edit.is_none() && self.queue.len() >= QUEUE_LIMIT {
            return Outcome::QueueFull;
        }
        // The delete takes the place of a queued edit, and applies to the revision that the edit was based on.
        let edit = edit.map(|position| self.queue.remove(position));
        let title = self
            .cached
            .remove(&note)
            .or_else(|| edit.as_ref().map(|edit| edit.title.clone()))
            .unwrap_or_default();
        self.drafts.remove(&Some(note));
        self.queue.push(ModelSave {
            note: Some(note),
            title,
            base_revision: edit.and_then(|edit| edit.base_revision).or(revision),
            photos: 0,
            delete: true,
            conflicted: false,
        });
        Outcome::Done
    }

    fn review(&mut self, position: usize, as_new_note: bool, content: &Content, revision: u64) -> Outcome {
        if content.title.trim().is_empty() {
            return Outcome::Invalid;
        }
        let save = &mut self.queue[position];
        let note = save.note.filter(|_| !as_new_note);
        *save = ModelSave::new(note, content, revision);
        Outcome::Done
    }

    fn confirm(&mut self, position: usize) {
        let save = self.queue.remove(position);
        match save.note {
            Some(note) if save.delete => {
                self.cached.remove(&note);
            }
            Some(note) => {
                self.cached.insert(note, save.title);
            }
            None => {
                self.cached.insert(self.next_note, save.title);
                self.next_note = self.next_note.checked_add(1).unwrap();
            }
        }
    }
}

impl ModelSave {
    fn new(note: Option<u32>, content: &Content, revision: u64) -> Self {
        Self {
            note,
            title: content.title.clone(),
            base_revision: note.map(|_| revision),
            photos: content.photos,
            delete: false,
            conflicted: false,
        }
    }
}

impl ReferenceStateMachine for OfflineQueue {
    type State = Model;
    type Transition = Action;

    fn init_state() -> BoxedStrategy<Model> {
        Just(Model {
            cached: (0..SAVED_NOTES).map(|note| (note, format!("Saved {note}"))).collect(),
            next_note: SAVED_NOTES,
            ..Model::default()
        })
        .boxed()
    }

    fn transitions(state: &Model) -> BoxedStrategy<Action> {
        let revision = 1_u64..4;
        let always = prop_oneof![
            2 => (editor(), title()).prop_map(|(note, title)| Action::SaveDraft { note, title }),
            1 => editor().prop_map(|note| Action::RemoveDraft { note }),
            5 => (editor(), content(), revision.clone())
                .prop_map(|(note, content, revision)| Action::Save { note, content, revision }),
            3 => (0..SAVED_NOTES, proptest::option::of(revision.clone()))
                .prop_map(|(note, revision)| Action::Delete { note, revision }),
            2 => Just(Action::Restart),
        ];
        if state.queue.is_empty() {
            return prop_oneof![12 => always, 1 => Just(Action::DiscardAll)].boxed();
        }
        let position = 0..state.queue.len();
        prop_oneof![
            12 => always,
            1 => Just(Action::DiscardAll),
            2 => position.clone().prop_map(|position| Action::DiscardSave { position }),
            3 => (position.clone(), any::<bool>(), content(), revision).prop_map(
                |(position, as_new_note, content, revision)| Action::Review {
                    position,
                    as_new_note,
                    content,
                    revision,
                }
            ),
            4 => position.clone().prop_map(|position| Action::Confirmed { position }),
            2 => position.prop_map(|position| Action::Conflicted { position }),
        ]
        .boxed()
    }

    fn apply(mut state: Model, action: &Action) -> Model {
        state.outcome = Outcome::Done;
        match action {
            Action::SaveDraft { note, title } => {
                state.drafts.insert(*note, title.clone());
            }
            Action::RemoveDraft { note } => {
                state.drafts.remove(note);
            }
            Action::Save {
                note,
                content,
                revision,
            } => state.outcome = state.save(*note, content, *revision),
            Action::Delete { note, revision } => state.outcome = state.delete(*note, *revision),
            Action::DiscardSave { position } => {
                state.queue.remove(*position);
            }
            Action::Review {
                position,
                as_new_note,
                content,
                revision,
            } => state.outcome = state.review(*position, *as_new_note, content, *revision),
            Action::Confirmed { position } => state.confirm(*position),
            Action::Conflicted { position } => state.queue[*position].conflicted = true,
            Action::Restart => {}
            Action::DiscardAll => {
                state.queue.clear();
                state.drafts.clear();
                state.cached.clear();
            }
        }
        state
    }

    /// Removing earlier actions while shrinking a failure can leave an action without its queue position.
    fn preconditions(state: &Model, action: &Action) -> bool {
        match action {
            Action::DiscardSave { position }
            | Action::Review { position, .. }
            | Action::Confirmed { position }
            | Action::Conflicted { position } => *position < state.queue.len(),
            _ => true,
        }
    }
}

impl StateMachineTest for OfflineQueue {
    type SystemUnderTest = OpenStore;
    type Reference = Self;

    fn init_test(model: &Model) -> OpenStore {
        let open = OpenStore::open(tempfile::tempdir().unwrap());
        let saved = model.cached.iter().map(|(note, title)| log_entry(*note, title));
        open.store.cache_entries(saved.collect()).unwrap();
        open
    }

    /// `model` already includes the action.
    fn apply(open: OpenStore, model: &Model, action: Action) -> OpenStore {
        let store = &open.store;
        let result = match action {
            Action::SaveDraft { note, title } => store.save_draft(draft(note, title)),
            Action::RemoveDraft { note } => store.remove_draft(note.map(note_id)),
            Action::Save {
                note,
                content,
                revision,
            } => store.enqueue(pending_save(note, content, revision)),
            Action::Delete { note, revision } => store.enqueue_delete(&note_id(note), revision),
            Action::DiscardSave { position } => store.remove_pending(&open.request_id(position)),
            Action::Review {
                position,
                as_new_note,
                content,
                revision,
            } => {
                let reviewed = store.pending_metadata().unwrap().remove(position);
                let note = reviewed.entry_id.filter(|_| !as_new_note);
                let mut save = pending_save(None, content, revision);
                save.base_revision = note.as_ref().map(|_| revision);
                save.entry_id = note;
                store.replace_pending(reviewed.request_id, save)
            }
            Action::Confirmed { position } => {
                confirm(store, &open.request_id(position), model);
                Ok(())
            }
            Action::Conflicted { position } => store.mark_conflict(&open.request_id(position)),
            Action::Restart => {
                let OpenStore { directory, store } = open;
                drop(store);
                return OpenStore::open(directory);
            }
            Action::DiscardAll => store.discard(),
        };
        assert_eq!(outcome(&result), model.outcome);
        open
    }

    fn check_invariants(open: &OpenStore, model: &Model) {
        let store = &open.store;
        let saves = store.pending_saves().unwrap();
        let conflicts = store.conflict_ids().unwrap();
        let queue: Vec<ModelSave> = saves.iter().map(|save| observed_save(save, &conflicts)).collect();
        assert_eq!(queue, model.queue);

        let cached: BTreeMap<String, String> = store
            .cached_entries()
            .unwrap()
            .into_iter()
            .map(|entry| (entry.id, entry.title))
            .collect();
        let expected: BTreeMap<String, String> = model
            .cached
            .iter()
            .map(|(note, title)| (note_id(*note), title.clone()))
            .collect();
        assert_eq!(cached, expected);

        for note in std::iter::once(None).chain((0..SAVED_NOTES).map(Some)) {
            let title = store.draft(note.map(note_id)).unwrap().map(|draft| draft.title);
            assert_eq!(title.as_ref(), model.drafts.get(&note), "draft of {note:?}");
        }

        // Every attachment file belongs to a queued save, so none is lost and none is left behind.
        let files: BTreeSet<String> = fs::read_dir(store.store_directory())
            .into_iter()
            .flatten()
            .map(|file| file.unwrap().path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "jpeg"))
            .map(|path| path.file_name().unwrap().to_str().unwrap().to_owned())
            .collect();
        let expected: BTreeSet<String> = saves
            .iter()
            .zip(&model.queue)
            .flat_map(|(save, expected)| (0..expected.photos).map(|index| format!("{}-{index}.jpeg", save.request_id)))
            .collect();
        assert_eq!(files, expected);
    }
}

/// Removes a save that the server accepted, after caching its result, in the order that the sync engine does.
fn confirm(store: &OfflineStore, request_id: &str, model: &Model) {
    let save = store.pending_save(request_id).unwrap().unwrap();
    let (saved, removed) = match save.entry_id {
        Some(id) if save.is_delete => (Vec::new(), vec![id]),
        Some(id) => {
            let mut entry = log_entry(0, &save.draft.title);
            entry.id = id;
            (vec![entry], Vec::new())
        }
        None => (
            vec![log_entry(model.next_note.checked_sub(1).unwrap(), &save.draft.title)],
            Vec::new(),
        ),
    };
    store.merge_cached_entries(saved, removed).unwrap();
    store.remove_pending(request_id).unwrap();
}

/// Describes a stored save as the model does.
fn observed_save(save: &PendingSave, conflicts: &BTreeSet<Uuid>) -> ModelSave {
    let photos = match &save.photo {
        EntryPhotoEdit::Keep => 0,
        EntryPhotoEdit::Change { add, .. } => {
            assert!(add.iter().all(|jpeg| jpeg == JPEG));
            add.len()
        }
    };
    ModelSave {
        note: save.entry_id.as_deref().map(note_number),
        title: save.draft.title.clone(),
        base_revision: save.base_revision,
        photos,
        delete: save.is_delete,
        conflicted: conflicts.contains(&Uuid::parse_str(&save.request_id).unwrap()),
    }
}

fn outcome(result: &Result<(), OfflineError>) -> Outcome {
    match result {
        Ok(()) => Outcome::Done,
        Err(OfflineError::InvalidInput) => Outcome::Invalid,
        Err(OfflineError::AlreadyPending) => Outcome::AlreadyPending,
        Err(OfflineError::QueueFull) => Outcome::QueueFull,
        Err(OfflineError::Storage) => panic!("the store could not read or write its files"),
    }
}

/// The editor of a saved note, or of a new one.
fn editor() -> impl Strategy<Value = Option<u32>> + Clone {
    prop_oneof![Just(None), (0..SAVED_NOTES).prop_map(Some)]
}

/// Mostly valid titles, and a blank one that the store refuses to queue.
fn title() -> impl Strategy<Value = String> + Clone {
    select(vec!["Heron", "Moss", "Järvi", "Site 10", " "]).prop_map(str::to_owned)
}

fn content() -> impl Strategy<Value = Content> + Clone {
    (title(), 0_usize..3).prop_map(|(title, photos)| Content { title, photos })
}

fn pending_save(note: Option<u32>, content: Content, revision: u64) -> PendingSave {
    PendingSave {
        request_id: new_entry_id(),
        entry_id: note.map(note_id),
        draft: EntryDraft {
            title: content.title,
            note: None,
            location: None,
            observed_at: None,
            tags: Vec::new(),
        },
        photo: EntryPhotoEdit::Change {
            keep_photo_ids: Vec::new(),
            add: vec![JPEG.to_vec(); content.photos],
        },
        audio: EntryAudioEdit::Keep,
        base_revision: note.map(|_| revision),
        is_delete: false,
    }
}

fn draft(note: Option<u32>, title: String) -> LocalDraft {
    LocalDraft {
        entry_id: note.map(note_id),
        title,
        note: String::new(),
        remove_location: false,
        tags: Vec::new(),
        keep_photo_ids: None,
        base_revision: None,
        remove_audio: false,
    }
}

fn log_entry(note: u32, title: &str) -> LogEntry {
    LogEntry {
        id: note_id(note),
        revision: 1,
        title: title.to_owned(),
        note: None,
        observed_at: None,
        created_at: SystemTime::UNIX_EPOCH,
        location: None,
        photos: Vec::new(),
        tags: Vec::new(),
        audio: None,
    }
}

fn note_id(note: u32) -> String {
    Uuid::from_u128(note.into()).to_string()
}

fn note_number(id: &str) -> u32 {
    u32::try_from(Uuid::parse_str(id).unwrap().as_u128()).unwrap()
}

prop_state_machine! {
    // Every step syncs files to disk, so this runs fewer cases than the pure property tests.
    #![proptest_config(ProptestConfig { cases: 24, ..ProptestConfig::default() })]

    #[test]
    fn the_queue_agrees_with_its_model(sequential 1..24 => OfflineQueue);
}
