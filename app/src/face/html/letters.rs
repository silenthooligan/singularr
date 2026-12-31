//! "Email" on the Updates page: where this person's mails go, and which they want.
use super::esc;
use crate::requests::store::letters::Mine;

/// The block. `None`: the owner sends no email, or this person's requests are not Singularr's.
pub fn block(mine: Option<&Mine>) -> String {
    let Some(mine) = mine.filter(|m| m.tells_decisions || m.tells_ready) else {
        return r#"<p class="rq-facts" id="email">Email is off. The server owner can turn it on.</p>"#
            .into();
    };
    let Some(shown) = &mine.shown else {
        return r#"<section class="rq-mail" id="email"><fieldset><legend>Email</legend>
        <p>You get an email when a request is answered and when it is ready to watch. It goes to the address of your Plex account and starts with your next sign-in.</p>
        <p class="rq-facts">To start it now, sign out and sign in again. Plex has to have confirmed the address.</p></fieldset></section>"#
            .into();
    };
    // A choice the owner sends nothing for is kept as it is.
    let choice = |name: &str, told: bool, on: bool, label: &str| {
        if told {
            let checked = if on { " checked" } else { "" };
            format!(
                r#"<label><input name="{name}" type="checkbox" value="yes"{checked}> {label}</label>"#
            )
        } else if on {
            format!(r#"<input type="hidden" name="{name}" value="yes">"#)
        } else {
            String::new()
        }
    };
    format!(
        r#"<form class="rq-mail" id="email" method="post" action="/requests/updates"><fieldset><legend>Email</legend>
        <p>Goes to {shown}, the address of your Plex account.</p>
        {decisions}{ready}
        <button class="rq-button" type="submit">Save email choices</button>
        <span class="rq-facts">Clear every box to get no email. Your updates stay here.</span></fieldset></form>"#,
        shown = esc(shown),
        decisions = choice(
            "decisions",
            mine.tells_decisions,
            mine.decisions.unwrap_or(true),
            "When a request is approved, declined or changed"
        ),
        ready = choice(
            "availability",
            mine.tells_ready,
            mine.ready.unwrap_or(true),
            "When it is ready to watch, or something is wrong with it"
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_block_says_where_the_mail_goes_and_offers_what_is_sent() {
        assert!(block(None).contains("Email is off"));
        let mut mine = Mine::for_test(None);
        let waits = block(Some(&mine));
        assert!(waits.contains("next sign-in") && !waits.contains("<form"));
        mine = Mine::for_test(Some("s\u{2026}@example.org"));
        let page = block(Some(&mine));
        assert!(page.contains("s\u{2026}@example.org") && page.matches("checkbox").count() == 2);
        mine.tells_decisions = false;
        let page = block(Some(&mine));
        assert!(page.matches("checkbox").count() == 1);
        assert!(page.contains(r#"type="hidden" name="decisions" value="yes""#));
        mine.tells_ready = false;
        assert!(block(Some(&mine)).contains("Email is off"));
    }
}
