use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::state::Action;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InputMode {
    Normal,
    Picker,
    Confirm,
}

pub fn action_for(key: KeyEvent, mode: InputMode) -> Option<Action> {
    match mode {
        InputMode::Picker => return picker_action(key),
        InputMode::Confirm => {
            return Some(Action::Confirm(matches!(
                key.code,
                KeyCode::Char('y' | 'Y') | KeyCode::Enter
            )));
        }
        InputMode::Normal => {}
    }
    let control = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char('d') if control => Some(Action::HalfDown),
        KeyCode::Char('u') if control => Some(Action::HalfUp),
        KeyCode::Char('f') if control => Some(Action::PageDown),
        KeyCode::Char('b') if control => Some(Action::PageUp),
        KeyCode::Char('e') if control => Some(Action::ScrollDown),
        KeyCode::Char('y') if control => Some(Action::ScrollUp),
        KeyCode::Char('o') if control => Some(Action::JumpBack),
        KeyCode::Char('c') if control => Some(Action::Quit),
        KeyCode::Char('j') | KeyCode::Down => Some(Action::Down),
        KeyCode::Char('k') | KeyCode::Up => Some(Action::Up),
        KeyCode::Char('g') | KeyCode::Home => Some(Action::Top),
        KeyCode::Char('G') | KeyCode::End => Some(Action::Bottom),
        KeyCode::PageDown => Some(Action::PageDown),
        KeyCode::PageUp => Some(Action::PageUp),
        KeyCode::Char(']') => Some(Action::NextRef),
        KeyCode::Char('[') => Some(Action::PrevRef),
        KeyCode::Char('h') => Some(Action::Head),
        KeyCode::Char('b') => Some(Action::OpenPicker),
        KeyCode::Char('d') => Some(Action::ToggleDetail),
        KeyCode::Tab => Some(Action::FocusNext),
        KeyCode::Char(' ') => Some(Action::Checkout),
        KeyCode::Char('/') => Some(Action::OpenFinder),
        KeyCode::Char('?') => Some(Action::ToggleHelp),
        KeyCode::Char('R') => Some(Action::ResetMenu),
        KeyCode::Char('r') => Some(Action::Rebase),
        KeyCode::Char('x') => Some(Action::AbortRebase),
        KeyCode::Char('f') => Some(Action::Fetch),
        KeyCode::Char('p') => Some(Action::Push),
        KeyCode::Char('P') => Some(Action::ForcePush),
        KeyCode::Enter => Some(Action::Open),
        KeyCode::Esc | KeyCode::Backspace => Some(Action::Back),
        KeyCode::Char('y') => Some(Action::CopyHash),
        KeyCode::Char('Y') => Some(Action::CopySubject),
        KeyCode::Char('n') => Some(Action::NextMatch),
        KeyCode::Char('N') => Some(Action::PrevMatch),
        KeyCode::Char('z') => Some(Action::Center),
        KeyCode::Char('>') => Some(Action::WidenGraph),
        KeyCode::Char('<') => Some(Action::NarrowGraph),
        KeyCode::Char('q') => Some(Action::Quit),
        _ => None,
    }
}

fn picker_action(key: KeyEvent) -> Option<Action> {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return match key.code {
            KeyCode::Char('c') => Some(Action::Quit),
            KeyCode::Char('n' | 'j') => Some(Action::PickerDown),
            KeyCode::Char('p' | 'k') => Some(Action::PickerUp),
            KeyCode::Char('d') => Some(Action::PickerPageDown),
            KeyCode::Char('u') => Some(Action::PickerClear),
            _ => None,
        };
    }
    match key.code {
        KeyCode::Tab => Some(Action::PickerDown),
        KeyCode::BackTab => Some(Action::PickerUp),
        KeyCode::PageDown => Some(Action::PickerPageDown),
        KeyCode::PageUp => Some(Action::PickerPageUp),
        KeyCode::Esc => Some(Action::Back),
        KeyCode::Enter if key.modifiers.contains(KeyModifiers::SHIFT) => {
            Some(Action::PickerCheckout)
        }
        KeyCode::Enter => Some(Action::PickerConfirm),
        KeyCode::Backspace => Some(Action::PickerBackspace),
        KeyCode::Down => Some(Action::PickerDown),
        KeyCode::Up => Some(Action::PickerUp),
        KeyCode::Char(character) => Some(Action::PickerChar(character)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn graph_keys_map_to_navigation() {
        assert_eq!(
            action_for(key(KeyCode::Char('j')), InputMode::Normal),
            Some(Action::Down)
        );
        assert_eq!(
            action_for(key(KeyCode::Up), InputMode::Normal),
            Some(Action::Up)
        );
        assert_eq!(
            action_for(key(KeyCode::Char('G')), InputMode::Normal),
            Some(Action::Bottom)
        );
        assert_eq!(
            action_for(
                KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL),
                InputMode::Normal
            ),
            Some(Action::HalfDown)
        );
        assert_eq!(
            action_for(key(KeyCode::Char(']')), InputMode::Normal),
            Some(Action::NextRef)
        );
        assert_eq!(
            action_for(key(KeyCode::Char('b')), InputMode::Normal),
            Some(Action::OpenPicker)
        );
        assert_eq!(
            action_for(key(KeyCode::Char('h')), InputMode::Normal),
            Some(Action::Head)
        );
        assert_eq!(
            action_for(key(KeyCode::Tab), InputMode::Normal),
            Some(Action::FocusNext)
        );
        assert_eq!(
            action_for(key(KeyCode::Char('d')), InputMode::Normal),
            Some(Action::ToggleDetail)
        );
        assert_eq!(
            action_for(key(KeyCode::Backspace), InputMode::Normal),
            Some(Action::Back)
        );
        assert_eq!(
            action_for(key(KeyCode::Char('q')), InputMode::Normal),
            Some(Action::Quit)
        );
    }

    #[test]
    fn vim_paging_and_view_scrolling_keys() {
        let control = |character| KeyEvent::new(KeyCode::Char(character), KeyModifiers::CONTROL);
        assert_eq!(
            action_for(control('f'), InputMode::Normal),
            Some(Action::PageDown)
        );
        assert_eq!(
            action_for(control('b'), InputMode::Normal),
            Some(Action::PageUp)
        );
        assert_eq!(
            action_for(control('e'), InputMode::Normal),
            Some(Action::ScrollDown)
        );
        assert_eq!(
            action_for(control('y'), InputMode::Normal),
            Some(Action::ScrollUp)
        );
        assert_eq!(
            action_for(key(KeyCode::PageDown), InputMode::Normal),
            Some(Action::PageDown)
        );
    }

    #[test]
    fn space_checks_out_and_a_confirmation_accepts_y_or_enter() {
        assert_eq!(
            action_for(key(KeyCode::Char(' ')), InputMode::Normal),
            Some(Action::Checkout)
        );
        assert_eq!(
            action_for(key(KeyCode::Char('y')), InputMode::Confirm),
            Some(Action::Confirm(true))
        );
        assert_eq!(
            action_for(key(KeyCode::Char('n')), InputMode::Confirm),
            Some(Action::Confirm(false))
        );
        assert_eq!(
            action_for(key(KeyCode::Enter), InputMode::Confirm),
            Some(Action::Confirm(true))
        );
    }

    #[test]
    fn shift_enter_in_a_list_checks_out_the_entry() {
        assert_eq!(
            action_for(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT),
                InputMode::Picker
            ),
            Some(Action::PickerCheckout)
        );
    }

    #[test]
    fn question_mark_opens_the_help() {
        assert_eq!(
            action_for(key(KeyCode::Char('?')), InputMode::Normal),
            Some(Action::ToggleHelp)
        );
    }

    #[test]
    fn reset_rebase_and_abort_keys() {
        assert_eq!(
            action_for(key(KeyCode::Char('R')), InputMode::Normal),
            Some(Action::ResetMenu)
        );
        assert_eq!(
            action_for(key(KeyCode::Char('r')), InputMode::Normal),
            Some(Action::Rebase)
        );
        assert_eq!(
            action_for(key(KeyCode::Char('x')), InputMode::Normal),
            Some(Action::AbortRebase)
        );
    }

    #[test]
    fn f_fetches() {
        assert_eq!(
            action_for(key(KeyCode::Char('f')), InputMode::Normal),
            Some(Action::Fetch)
        );
    }

    #[test]
    fn p_pushes_and_shift_p_force_pushes() {
        assert_eq!(
            action_for(key(KeyCode::Char('p')), InputMode::Normal),
            Some(Action::Push)
        );
        assert_eq!(
            action_for(key(KeyCode::Char('P')), InputMode::Normal),
            Some(Action::ForcePush)
        );
    }

    #[test]
    fn slash_opens_the_finder() {
        assert_eq!(
            action_for(key(KeyCode::Char('/')), InputMode::Normal),
            Some(Action::OpenFinder)
        );
    }

    #[test]
    fn lists_move_with_control_keys_tab_and_pages() {
        let control = |character| KeyEvent::new(KeyCode::Char(character), KeyModifiers::CONTROL);
        for (event, action) in [
            (control('n'), Action::PickerDown),
            (control('j'), Action::PickerDown),
            (control('p'), Action::PickerUp),
            (control('k'), Action::PickerUp),
            (control('u'), Action::PickerClear),
            (key(KeyCode::Tab), Action::PickerDown),
            (key(KeyCode::BackTab), Action::PickerUp),
            (key(KeyCode::PageDown), Action::PickerPageDown),
            (key(KeyCode::PageUp), Action::PickerPageUp),
        ] {
            assert_eq!(action_for(event, InputMode::Picker), Some(action));
        }
    }

    #[test]
    fn copy_repeat_find_and_center_keys() {
        for (code, action) in [
            (KeyCode::Char('y'), Action::CopyHash),
            (KeyCode::Char('Y'), Action::CopySubject),
            (KeyCode::Char('n'), Action::NextMatch),
            (KeyCode::Char('N'), Action::PrevMatch),
            (KeyCode::Char('z'), Action::Center),
            (KeyCode::Char('>'), Action::WidenGraph),
            (KeyCode::Char('<'), Action::NarrowGraph),
        ] {
            assert_eq!(action_for(key(code), InputMode::Normal), Some(action));
        }
    }

    #[test]
    fn picker_types_letters_and_moves_with_arrows() {
        assert_eq!(
            action_for(key(KeyCode::Char('j')), InputMode::Picker),
            Some(Action::PickerChar('j'))
        );
        assert_eq!(
            action_for(key(KeyCode::Char(' ')), InputMode::Picker),
            Some(Action::PickerChar(' '))
        );
        assert_eq!(
            action_for(key(KeyCode::Down), InputMode::Picker),
            Some(Action::PickerDown)
        );
        assert_eq!(
            action_for(key(KeyCode::Backspace), InputMode::Picker),
            Some(Action::PickerBackspace)
        );
        assert_eq!(
            action_for(key(KeyCode::Esc), InputMode::Picker),
            Some(Action::Back)
        );
        assert_eq!(
            action_for(key(KeyCode::Enter), InputMode::Picker),
            Some(Action::PickerConfirm)
        );
    }
}
