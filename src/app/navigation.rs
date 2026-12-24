//! Shared bounded navigation and viewport scrolloff for list-based surfaces.
//! Pure helpers are used by the reader, mailbox list, contacts, and pickers.

pub(crate) fn bounded_index(current: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    current.saturating_add_signed(delta).min(len - 1)
}

/// Cycle through a list. Normalize the cursor before applying the delta so a
/// stale index after filtering cannot escape the range.
pub(crate) fn wrapped_index(current: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    let current = current % len;
    let step = delta.unsigned_abs() % len;
    if delta < 0 {
        if step <= current {
            current - step
        } else {
            len - (step - current)
        }
    } else if current >= len - step {
        current - (len - step)
    } else {
        current + step
    }
}

/// Locate a filtered item's position, independent of its original list index.
/// Returning None on an empty result avoids indexing stale selections.
pub(crate) fn filtered_position(matches: &[usize], selected: usize) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    Some(
        matches
            .iter()
            .position(|&index| index == selected)
            .unwrap_or(0),
    )
}

/// Move within a list of original indices, optionally wrapping at the ends.
pub(crate) fn filtered_move(
    matches: &[usize],
    selected: usize,
    delta: isize,
    wrap: bool,
) -> Option<(usize, usize)> {
    let position = filtered_position(matches, selected)?;
    let next = if wrap {
        wrapped_index(position, matches.len(), delta)
    } else {
        bounded_index(position, matches.len(), delta)
    };
    Some((matches[next], next))
}

/// Animate one row of an already queued smooth scroll. The caller controls
/// whether its preview updates at *each* row or only at the destination.
/// The target is cleared on arrival or when the list becomes empty.
pub(crate) fn smooth_step(
    selected: usize,
    target: &mut Option<usize>,
    len: usize,
) -> (usize, bool) {
    if len == 0 {
        *target = None;
        return (0, false);
    }
    let current = selected.min(len - 1);
    let Some(destination) = *target else {
        return (current, false);
    };
    let destination = destination.min(len - 1);
    if destination == current {
        *target = None;
        return (current, false);
    }
    let next = bounded_index(current, len, if destination > current { 1 } else { -1 });
    *target = (next != destination).then_some(destination);
    (next, true)
}

/// Scroll a viewport just enough to keep its selection inside the requested
/// margin. Works in *display rows* for wrapped reader content.
pub(crate) fn reveal_row(
    current_offset: usize,
    index: usize,
    view_height: usize,
    max_scroll: usize,
    preferred_scrolloff: usize,
) -> usize {
    let height = view_height.max(1);
    let scrolloff = preferred_scrolloff.min(height.saturating_sub(1) / 2);
    let offset = current_offset.min(max_scroll);
    let upper_guard = offset.saturating_add(scrolloff);
    let lower_guard = offset.saturating_add(height.saturating_sub(scrolloff + 1));
    if index < upper_guard {
        index.saturating_sub(scrolloff).min(max_scroll)
    } else if index > lower_guard {
        index
            .saturating_add(scrolloff + 1)
            .saturating_sub(height)
            .min(max_scroll)
    } else {
        offset
    }
}

#[cfg(test)]
mod tests;
