use super::*;

// Handler actions are inline subprograms, skipped until a condition selects one.
pub(super) fn finish(steps: &mut Vec<Step>, blocks: &mut Vec<Block>, declaring: &mut bool) {
    if let Some(&Block::Handler(index)) = blocks.last() {
        blocks.pop();
        steps.push(Step::HandlerReturn);
        let dest = steps.len();
        let Step::Handler { after, .. } = &mut steps[index] else {
            unreachable!()
        };
        *after = dest;
        *declaring = true;
    }
}

pub(super) fn declare<'a>(
    part: &'a [Token],
    steps: &mut Vec<Step>,
    blocks: &mut Vec<Block>,
    declaring: &mut bool,
    conditions: &Conditions,
) -> Result<Option<&'a [Token]>> {
    let [cmd, name, ty, rest @ ..] = part else {
        return Ok(None);
    };
    if word(cmd) != "DECLARE" {
        return Ok(None);
    }
    require(*declaring, "1064 42000 Expected variable declaration")?;
    let start = match blocks.last() {
        Some(Block::Compound { start, .. }) => *start,
        None => 0,
        _ => return Err(UNBALANCED.into()),
    };
    let declarations = &steps[start..];
    if word(ty) != "HANDLER" {
        if word(ty) != "CURSOR" {
            require(
                !declarations
                    .iter()
                    .any(|s| matches!(s, Step::Handler { .. } | Step::Cursor { .. })),
                "1337 42000 Variable declaration after cursor or handler declaration",
            )?;
        }
        return Ok(None);
    }
    let [f, handlers @ ..] = rest else {
        return Err(UNBALANCED.into());
    };
    require(
        word(f) == "FOR" && matches!(word(name).as_str(), "EXIT" | "CONTINUE"),
        UNBALANCED,
    )?;
    let (matches, action) = conditions.handlers(handlers, declarations, start)?;
    require(!action.is_empty(), UNBALANCED)?;
    *declaring = false;
    blocks.push(Block::Handler(steps.len()));
    steps.push(Step::Handler {
        conditions: matches,
        exit: word(name) == "EXIT",
        after: usize::MAX,
        scope: start..usize::MAX,
    });
    Ok(Some(action))
}

pub(super) fn branch(step: &Step, pc: &mut usize, active: &mut Vec<HandlerFrame>) -> Result<bool> {
    match step {
        Step::Handler { after, .. } => *pc = *after,
        Step::HandlerReturn => {
            *pc = active.pop().ok_or(UNBALANCED)?.resume;
            while active.last().is_some_and(|h| !h.body.contains(pc)) {
                active.pop();
            }
        }
        Step::Jump(next) => *pc = *next,
        _ => return Ok(false),
    }
    Ok(true)
}

pub(super) fn dispatch(
    steps: &[Step],
    pc: &mut usize,
    active: &mut Vec<HandlerFrame>,
    current: &[Record],
    error: Option<&String>,
    warnings: &mut Vec<(u16, String)>,
) -> bool {
    let Some(last) = current.last() else {
        return false;
    };
    let (errno, state, warning) = (last.errno, &last.state, error.is_none());
    // Prefer the innermost scope, then error number, SQLSTATE and class.
    let failed = *pc - 1;
    let handler = steps[..failed]
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            let Step::Handler {
                conditions,
                exit,
                after,
                scope,
            } = s
            else {
                return None;
            };
            // An active handler and its siblings cannot catch
            // a condition raised by the handler itself.
            if !scope.contains(&failed) || active.iter().any(|h| h.scope_start == scope.start) {
                return None;
            }
            let priority = conditions
                .iter()
                .filter_map(|c| c.priority(errno, state, warning))
                .max()?;
            Some((scope, priority, *exit, i + 1..*after))
        })
        .max_by_key(|(scope, priority, ..)| (scope.start, *priority));
    if let Some((scope, _, exit, body)) = handler {
        let resume = if exit { scope.end } else { *pc };
        *pc = body.start;
        active.push(HandlerFrame {
            body,
            scope_start: scope.start,
            resume,
            records: current.to_vec(),
            error: error.cloned(),
            warnings: std::mem::take(warnings),
        });
        true
    } else {
        false
    }
}
