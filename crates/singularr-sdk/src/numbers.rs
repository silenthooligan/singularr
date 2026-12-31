//! The number a title goes by. It is TMDB's, except for a show TMDB has no record of: that one goes
//! by TVDB's number, else TVmaze's, in a range above every number TMDB gives. So the number itself
//! says where the title's record is read, and nothing has to be looked up to know it.

/// Where the numbers of TVDB's shows and of TVmaze's begin.
const TVDB: i64 = 1_000_000_000_000;
const TVMAZE: i64 = 2_000_000_000_000;
/// The highest number that is TMDB's.
pub const TMDB_LAST: i64 = TVDB;

/// Where the record of a title is read, with its number there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    Tmdb(i64),
    Tvdb(i64),
    Tvmaze(i64),
}

impl Source {
    pub fn of(number: i64) -> Source {
        match number {
            n if n > TVMAZE => Source::Tvmaze(n - TVMAZE),
            n if n > TVDB => Source::Tvdb(n - TVDB),
            n => Source::Tmdb(n),
        }
    }

    /// The number the title goes by here.
    pub fn number(self) -> i64 {
        match self {
            Source::Tmdb(n) => n,
            Source::Tvdb(n) => TVDB + n,
            Source::Tvmaze(n) => TVMAZE + n,
        }
    }

    /// The source as it is stored and named to a provider.
    pub fn id(self) -> &'static str {
        match self {
            Source::Tmdb(_) => "tmdb",
            Source::Tvdb(_) => "tvdb",
            Source::Tvmaze(_) => "tvmaze",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Source::Tmdb(_) => "TMDB",
            Source::Tvdb(_) => "TVDB",
            Source::Tvmaze(_) => "TVmaze",
        }
    }
}

/// The number at TMDB, for what is written into a name or said to another service. `None`: the
/// title has none, and its other ids have to do.
pub fn at_tmdb(number: i64) -> Option<i64> {
    match Source::of(number) {
        Source::Tmdb(n) if n > 0 => Some(n),
        _ => None,
    }
}

/// Whether a media server that lists a title with these ids means the title of this number.
pub fn same(number: i64, tmdb: Option<i64>, tvdb: Option<i64>) -> bool {
    match Source::of(number) {
        Source::Tmdb(n) => tmdb == Some(n),
        Source::Tvdb(n) => tvdb == Some(n),
        Source::Tvmaze(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_says_where_its_record_is() {
        for source in [
            Source::Tmdb(1131),
            Source::Tvdb(345_246),
            Source::Tvmaze(3593),
        ] {
            assert_eq!(Source::of(source.number()), source);
        }
        assert_eq!(at_tmdb(1131), Some(1131));
        assert_eq!(at_tmdb(0), None);
        assert_eq!(at_tmdb(Source::Tvdb(345_246).number()), None);
        // A number a browser holds exactly.
        assert!(Source::Tvmaze(99_999_999).number() < 1 << 53);
    }

    #[test]
    fn a_show_without_a_tmdb_number_is_known_by_tvdbs() {
        let number = Source::Tvdb(345_246).number();
        // The server's TMDB number is one of the two shows TMDB makes of it.
        assert!(same(number, Some(72_844), Some(345_246)));
        assert!(!same(number, Some(72_844), Some(1)));
        assert!(same(1131, Some(1131), Some(9)));
        assert!(!same(1131, None, Some(1131)));
    }
}
