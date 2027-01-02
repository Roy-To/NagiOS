# Development second Profile: isolation checks for one signed-in user

Status: the image mode, the scenario and its Host tests exist. **No guest has run
them yet.** A pass is development evidence, not 0.2 acceptance.

Nagi 0.2 has one user, and the product has no way to add another. To check that
nothing leaks from another Profile, a development image can hold a second one.

`build_main_image.py --second-profile` builds PID 1 with the Cargo feature
`linux-dev-second-profile` and the compiler cfg `nagi_dev_second_profile`; each
use in PID 1 needs both. After the owner is registered, and before the login
screen, PID 1 at every start:

1. adds one fixed second user with its own Profile to Identity, through the C1
   authorization and C3 gate that registered the owner, or finds the one it
   added before. Any other set of users is refused. No account record is
   written, so nobody can sign in as this user;
2. reserves that Profile's Files root as a sign-in would, and creates
   `m23-hidden` there once;
3. logs `NAGI_DEV_SECOND_PROFILE_READY`. A failure stops the login.

`run_main_image_scenarios.py` runs `saved-work` only with such an image, and no
other scenario with it. The signed-in owner searches for `m23-hidden` and for a
name that exists nowhere; the two screens must be identical (M23.06, M19.02).

A direct read of the other Profile's file (M08.01) is not covered: no screen of
the signed-in user can ask for one. The receipt lists it under `not_covered`.

The release configuration (`build_task24_acceptance_elf.sh --release`) names
neither the feature nor the cfg, and a Host test checks that. Its ELF gate has a
fixed marker list that does not include this one, so it would not report it.
The image builder refuses a PID 1 whose marker does not match the requested mode.
