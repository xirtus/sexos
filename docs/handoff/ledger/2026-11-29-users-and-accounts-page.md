# 2026-11-29 Users & Accounts in Tatami (Leeloo stage 2b, part 2)

Andreas on test 49: "theres no user stub in the system settings and i cant change my
user id image or figure out where the password goes".

- Built on the Tatami rebuild (#892): "Users & Accounts" is a row in `SIDEBAR_ITEMS`
  (new `Icon::Person`), after Lock Screen & Power.
- Tatami: the sidebar profile card is now the account card (picture, name or a
  highlighted "Add your name") and opens a new **Users & Accounts** page: large
  picture, 12 colours plus initial/lips choice, name field (highlighted while empty,
  Enter or Save), Set/Change Password, and the sign-in rows (phone, 2-step, recovery,
  Leeloo Passport) with their state. Nothing is
  set automatically.
- ABI: `sex_config::account` gains `SET_PICTURE = 5` (Settings only) and `Info.picture`
  (bits 24..40). `Picture { colour, lips }`, code = colour % 12 | lips << 8, stored in
  the record as `builtin:<code>`.
- ABI: `screen_state::OP_LOCK_NAME` arg0 now carries the picture in bits 16..32; the
  lock card draws the chosen colour and initial or lips.
- `sex_app::settings`: `account`, `set_account_name`, `set_account_picture`.
- Logs: `[settings.account]`, `[display.lock.name] ... picture=`.
- Setup assistant Account step: a "Your name" box first (highlighted while empty, never
  filled for the person; prefilled only from an existing account), then password and
  confirm. `setup::Out::Account { name, password }` replaces `Out::Password`; the name
  goes to the same Files account store (`set_account_name`). Tab goes round the boxes;
  Enter in a filled name box moves to the password, and Enter with every box empty still
  continues (the gates rely on it).
- Next: photo pictures (Passport sync), Boudoir.
