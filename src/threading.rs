//! Mailbox-scoped, conservative header threading. Native provider IDs win;
//! missing ancestors are represented by their RFC 5322 IDs, not fake rows.
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};

use crate::model::{MessageHeaders, MessageId, MessageSummary};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalThreadView {
    Collapsed,
    Conversation(MessageId),
}

/// A row in the mailbox projection, never a synthetic message target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadRow {
    Plain,
    Collapsed(usize),
    Expanded(usize),
    Child { last: bool },
}

fn root(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

fn union(parent: &mut [usize], a: usize, b: usize) {
    let a = root(parent, a);
    let b = root(parent, b);
    if a != b {
        parent[a.max(b)] = a.min(b);
    }
}

fn header_id(id: &str) -> Option<&str> {
    let id = id.trim().trim_start_matches('<').trim_end_matches('>');
    (!id.is_empty() && id.len() <= 998 && !id.chars().any(char::is_whitespace)).then_some(id)
}

/// Canonical message indices, one group per conversation. Native IDs are
/// scoped by the caller to one account/mailbox. A conflicting header chain
/// must never merge two distinct server conversations.
fn groups(messages: &[MessageSummary]) -> Vec<Vec<usize>> {
    let mut parents: Vec<_> = (0..messages.len()).collect();
    let mut tokens = HashMap::new();
    for (i, msg) in messages.iter().enumerate() {
        for id in msg
            .message_id
            .iter()
            .chain(msg.in_reply_to.iter())
            .chain(msg.references.iter().rev().take(128))
            .filter_map(|id| header_id(id))
        {
            if let Some(previous) = tokens.insert(id, i) {
                union(&mut parents, i, previous);
            }
        }
    }
    // A standard IMAP THREAD root UID is a snapshot hint, not a stable
    // provider identity. It can join header components, but cannot override
    // a conflicting JMAP or Gmail thread ID.
    let mut hints = HashMap::new();
    for (i, msg) in messages.iter().enumerate() {
        if let Some(id) = msg
            .thread_id
            .as_deref()
            .filter(|id| id.starts_with("imap-ref:"))
            && let Some(previous) = hints.insert(id, i)
        {
            union(&mut parents, i, previous);
        }
    }
    let mut authority = HashMap::<usize, Option<&str>>::new();
    for (i, msg) in messages.iter().enumerate() {
        if let Some(id) = msg
            .thread_id
            .as_deref()
            .filter(|id| !id.is_empty() && !id.starts_with("imap-ref:"))
        {
            let component = root(&mut parents, i);
            authority
                .entry(component)
                .and_modify(|old| {
                    if *old != Some(id) {
                        *old = None;
                    }
                })
                .or_insert(Some(id));
        }
    }
    // Separate namespaces prevent an RFC header ID from masquerading as a
    // server ID. Ambiguous unassigned messages retain a local group.
    let mut grouped = HashMap::<(Option<&str>, usize), Vec<usize>>::new();
    for (i, msg) in messages.iter().enumerate() {
        let component = root(&mut parents, i);
        let native = msg
            .thread_id
            .as_deref()
            .filter(|id| !id.is_empty() && !id.starts_with("imap-ref:"))
            .or_else(|| authority.get(&component).copied().flatten());
        let key = if native.is_some() {
            (native, 0)
        } else {
            (None, component)
        };
        grouped.entry(key).or_default().push(i);
    }
    let mut groups: Vec<_> = grouped.into_values().collect();
    for group in &mut groups {
        group.sort_unstable_by(|a, b| {
            messages[*b]
                .timestamp
                .cmp(&messages[*a].timestamp)
                .then_with(|| messages[*b].id.cmp(&messages[*a].id))
        });
    }
    groups.sort_unstable_by(|a, b| {
        messages[b[0]]
            .timestamp
            .cmp(&messages[a[0]].timestamp)
            .then_with(|| messages[b[0]].id.cmp(&messages[a[0]].id))
    });
    groups
}

/// Reuse the graph during rendering and navigation. Weak pointers keep the
/// allocation identities stable without retaining message headers or bodies.
#[derive(Default)]
pub struct LocalThreadIndex {
    headers: Vec<Weak<MessageHeaders>>,
    groups: Vec<Vec<usize>>,
    member_counts: Vec<usize>,
    group_indices: Vec<usize>,
    representatives: Vec<usize>,
    collapsed: Vec<usize>,
    inline: Option<InlineProjection>,
}

struct InlineProjection {
    expanded: HashSet<MessageId>,
    extra: HashSet<MessageId>,
    hidden: HashSet<MessageId>,
    rows: Arc<Vec<(usize, ThreadRow)>>,
    indices: Arc<Vec<usize>>,
}

impl LocalThreadIndex {
    fn refresh(&mut self, messages: &[MessageSummary]) {
        if self.headers.len() != messages.len()
            || self
                .headers
                .iter()
                .zip(messages)
                .any(|(old, msg)| old.as_ptr() != Arc::as_ptr(&msg.headers))
        {
            self.inline = None;
            self.groups = groups(messages);
            self.headers = messages
                .iter()
                .map(|msg| Arc::downgrade(&msg.headers))
                .collect();
            self.member_counts = vec![1; messages.len()];
            self.representatives = vec![0; messages.len()];
            self.group_indices = vec![0; messages.len()];
            self.collapsed.clear();
            for (group_index, group) in self.groups.iter().enumerate() {
                // Preserve the mailbox's existing order when collapsing it.
                // The first row is its representative, even for UID ordering.
                let representative = *group.iter().min().expect("nonempty thread");
                self.collapsed.push(representative);
                for &index in group {
                    self.member_counts[index] = group.len();
                    self.group_indices[index] = group_index;
                    self.representatives[index] = representative;
                }
            }
            self.collapsed.sort_unstable();
        }
    }

    #[cfg(test)]
    pub fn member_counts(&mut self, messages: &[MessageSummary]) -> &[usize] {
        self.refresh(messages);
        &self.member_counts
    }

    pub fn representative(&mut self, messages: &[MessageSummary], index: usize) -> Option<usize> {
        self.refresh(messages);
        self.representatives.get(index).copied()
    }

    /// Expand by actual message IDs, not list positions or the current root.
    /// The same conversation stays expanded when a newer reply becomes its root.
    pub fn inline_rows(
        &mut self,
        messages: &[MessageSummary],
        expanded: &HashSet<MessageId>,
        extra: &HashSet<MessageId>,
        hidden: &HashSet<MessageId>,
    ) -> Arc<Vec<(usize, ThreadRow)>> {
        self.ensure_inline(messages, expanded, extra, hidden);
        Arc::clone(&self.inline.as_ref().expect("inline projection").rows)
    }

    pub fn inline_indices(
        &mut self,
        messages: &[MessageSummary],
        expanded: &HashSet<MessageId>,
        extra: &HashSet<MessageId>,
        hidden: &HashSet<MessageId>,
    ) -> Arc<Vec<usize>> {
        self.ensure_inline(messages, expanded, extra, hidden);
        Arc::clone(&self.inline.as_ref().expect("inline projection").indices)
    }

    fn ensure_inline(
        &mut self,
        messages: &[MessageSummary],
        expanded: &HashSet<MessageId>,
        extra: &HashSet<MessageId>,
        hidden: &HashSet<MessageId>,
    ) {
        self.refresh(messages);
        if self.inline.as_ref().is_some_and(|cached| {
            &cached.expanded == expanded && &cached.extra == extra && &cached.hidden == hidden
        }) {
            return;
        }
        let mut rows = Vec::with_capacity(messages.len());
        // A pending removal must not hide unrelated replies in a collapsed
        // conversation. Choose the first surviving canonical row, preserving
        // canonical mailbox order. No cloned message headers are needed.
        let surviving;
        let representatives = if hidden.is_empty() {
            self.collapsed.as_slice()
        } else {
            let mut rows = self
                .groups
                .iter()
                .filter_map(|group| {
                    group
                        .iter()
                        .copied()
                        .filter(|&i| !hidden.contains(&messages[i].id))
                        .min()
                })
                .collect::<Vec<_>>();
            rows.sort_unstable();
            surviving = rows;
            surviving.as_slice()
        };
        for &representative in representatives {
            // Supplemental server results may be older than the normal window.
            // They must not create unrelated top-level mailbox rows.
            if extra.contains(&messages[representative].id) {
                continue;
            }
            let group = &self.groups[self.group_indices[representative]];
            let count = if hidden.is_empty() {
                self.member_counts[representative]
            } else {
                group
                    .iter()
                    .filter(|&&i| !hidden.contains(&messages[i].id))
                    .count()
            };
            let open = group
                .iter()
                .any(|&i| expanded.contains(&messages[i].id) && !hidden.contains(&messages[i].id));
            let marker = if count <= 1 {
                ThreadRow::Plain
            } else if open {
                ThreadRow::Expanded(count)
            } else {
                ThreadRow::Collapsed(count)
            };
            rows.push((representative, marker));
            if open && count > 1 {
                let mut children = group
                    .iter()
                    .copied()
                    .filter(|&i| i != representative && !hidden.contains(&messages[i].id))
                    .peekable();
                while let Some(index) = children.next() {
                    rows.push((
                        index,
                        ThreadRow::Child {
                            last: children.peek().is_none(),
                        },
                    ));
                }
            }
        }
        let indices = Arc::new(rows.iter().map(|(index, _)| *index).collect());
        self.inline = Some(InlineProjection {
            expanded: expanded.clone(),
            extra: extra.clone(),
            hidden: hidden.clone(),
            rows: Arc::new(rows),
            indices,
        });
    }

    /// Expand the supplied collapsed rows after a single index refresh.
    pub fn expand_collapsed_rows(
        &mut self,
        messages: &[MessageSummary],
        rows: &[(usize, ThreadRow)],
        expanded: &mut HashSet<MessageId>,
    ) {
        self.refresh(messages);
        for &(representative, row) in rows {
            if matches!(row, ThreadRow::Collapsed(_))
                && let Some(&group) = self.group_indices.get(representative)
            {
                expanded.extend(self.groups[group].iter().map(|&i| messages[i].id.clone()));
            }
        }
    }

    pub fn group_members(&mut self, messages: &[MessageSummary], index: usize) -> &[usize] {
        self.refresh(messages);
        self.group_indices
            .get(index)
            .map_or(&[], |&group| self.groups[group].as_slice())
    }

    pub fn visible_indices(
        &mut self,
        messages: &[MessageSummary],
        view: &LocalThreadView,
    ) -> Vec<usize> {
        self.refresh(messages);
        match view {
            LocalThreadView::Collapsed => self.collapsed.clone(),
            LocalThreadView::Conversation(id) => self
                .groups
                .iter()
                .find(|g| g.iter().any(|i| &messages[*i].id == id))
                .cloned()
                .unwrap_or_default(),
        }
    }
}

/// Only enrich identities of known canonical rows. Results never change
/// canonical ordering, flags, pagination or body data.
pub fn merge_native_ids(
    canonical: &mut [MessageSummary],
    ids: &HashMap<MessageId, String>,
) -> bool {
    let mut changed = false;
    for message in canonical {
        if let Some(id) = ids.get(&message.id)
            && message.thread_id.as_ref() != Some(id)
        {
            message.thread_id = Some(id.clone());
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
fn visible_indices(messages: &[MessageSummary], view: &LocalThreadView) -> Vec<usize> {
    LocalThreadIndex::default().visible_indices(messages, view)
}

#[cfg(test)]
mod tests;
