//! RRC room names. One rule for the runtime's hub traffic and for the share
//! links the messenger builds, so a link's room is the room that gets joined.

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RoomError {
    #[error("room name is empty")]
    Empty,
    #[error("room name exceeds the hub's {0}-byte limit")]
    TooLong(usize),
}

/// The reference hub treats room names as trimmed, case-insensitive UTF-8.
/// It has no leading-`#` convention and allows spaces, so neither is
/// rewritten. A `max_bytes` of 0 means no limit.
pub fn normalize_room(value: &str, max_bytes: usize) -> Result<String, RoomError> {
    let room = value.trim().to_lowercase();
    if room.is_empty() {
        return Err(RoomError::Empty);
    }
    if max_bytes > 0 && room.len() > max_bytes {
        return Err(RoomError::TooLong(max_bytes));
    }
    Ok(room)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rooms_are_trimmed_lowercase_and_bounded() {
        assert_eq!(normalize_room(" Field Team ", 64).unwrap(), "field team");
        assert_eq!(normalize_room("#Ops", 64).unwrap(), "#ops");
        assert_eq!(normalize_room("   ", 64), Err(RoomError::Empty));
        assert_eq!(normalize_room("abcdef", 5), Err(RoomError::TooLong(5)));
        assert_eq!(normalize_room("abcdef", 0).unwrap(), "abcdef");
    }
}
