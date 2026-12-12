//! 0.2 M11 host proposal for one validated preference, outside the product runtime.
//! Run with rustc --edition=2021 --test tests/settings-config/precedence.rs -o <test>
//! and execute <test>. Scope IDs are synthetic selectors, never authorization.
//! Mandatory policy and session overrides are outside this four-scope comparison.

use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct Profile {
    user: u32,
    id: u32,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Scope {
    System,
    User(u32),
    Profile(Profile),
    App(Profile, &'static str),
}

// Return provenance even when two layers supply the same value. Only absence
// means inherit. An explicit false must override a true lower-layer preference.
fn resolve<T: Copy>(
    values: &HashMap<Scope, T>,
    profile: Profile,
    app: Option<&'static str>,
    default: T,
) -> (Option<Scope>, T) {
    let app_scope = app.map(|id| Scope::App(profile, id));
    app_scope
        .into_iter()
        .chain([
            Scope::Profile(profile),
            Scope::User(profile.user),
            Scope::System,
        ])
        .find_map(|scope| values.get(&scope).map(|&value| (Some(scope), value)))
        .unwrap_or((None, default))
}

const HOME: Profile = Profile { user: 1, id: 7 };
const APP: &str = "example.reader";

#[test]
fn most_specific_present_preference_wins_for_every_subset() {
    let layers = [
        (Scope::System, 10),
        (Scope::User(HOME.user), 20),
        (Scope::Profile(HOME), 30),
        (Scope::App(HOME, APP), 40),
    ];
    for mask in 0..16 {
        let mut values = HashMap::new();
        for (bit, &(scope, value)) in layers.iter().enumerate().rev() {
            if mask & (1 << bit) != 0 {
                values.insert(scope, value);
            }
        }
        let expected = match mask {
            0 => (None, 5),
            1 => (Some(layers[0].0), 10),
            2..=3 => (Some(layers[1].0), 20),
            4..=7 => (Some(layers[2].0), 30),
            _ => (Some(layers[3].0), 40),
        };
        assert_eq!(resolve(&values, HOME, Some(APP), 5), expected, "{mask:04b}");
    }
}

#[test]
fn overrides_follow_the_selected_user_profile_and_app() {
    let work = Profile {
        user: HOME.user,
        id: 8,
    };
    let other = Profile {
        user: 2,
        id: HOME.id,
    };
    let app = Scope::App(HOME, APP);
    let mut values = HashMap::from([
        (Scope::System, false),
        (Scope::User(HOME.user), true),
        (Scope::Profile(HOME), true),
        (app, false),
    ]);
    let inherited = (Some(Scope::Profile(HOME)), true);
    assert_eq!(resolve(&values, HOME, Some(APP), true), (Some(app), false));
    assert_eq!(resolve(&values, HOME, None, false), inherited);
    assert_eq!(
        resolve(&values, HOME, Some("example.editor"), false),
        inherited
    );
    assert_eq!(
        resolve(&values, work, Some(APP), false),
        (Some(Scope::User(HOME.user)), true)
    );
    assert_eq!(
        resolve(&values, other, Some(APP), true),
        (Some(Scope::System), false)
    );
    values.remove(&app);
    assert_eq!(resolve(&values, HOME, Some(APP), false), inherited);
}
