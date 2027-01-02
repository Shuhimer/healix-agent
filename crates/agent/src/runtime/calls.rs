//! One batch of tool calls, from preparation through execution and recording.
//! Both interactive shell commands and model calls use the same file tracking.
use super::*;

/// For looking through the workspace beside a command.
const LOOK: Duration = Duration::from_secs(5);
const CANCELLED: &str = "NOT EXECUTED: cancelled by the operator.";
const REFUSED: &str = "DENIED by policy";
/// For the refusal of a client that has no person, such as `healix run` in a
/// script. Models took the answer of a person for a reason to try another way.
const NOBODY: &str = "NOT APPROVED: nobody can approve anything while this work runs, so the request was refused \
    automatically. No person has decided about it. Do not try to reach the same with another command or tool: that is refused \
    as well. Continue with work that needs no approval, and say at the end what was left out because of this.";
/// What the model hears of a call that the policy denied.
fn refusal(reason: &str, s: &Session) -> String {
    if reason == READ_ONLY && s.planning() {
        return PLANNING_DENIED.into();
    }
    format!("{REFUSED}: {reason}. Do not try to achieve the same effect another way.")
}

impl Runtime {
    /// Run the calls of one model response and store a result for each, in
    /// order. Neighbouring read-only calls run in parallel; changes, and calls whose
    /// order matters, run alone.
    pub(super) async fn execute(
        self: &Arc<Self>,
        s: &Arc<Session>,
        calls: Vec<ToolCall>,
        ui: &Arc<dyn Ui>,
        cancel: &CancellationToken,
        repeats: &mut Repeats,
    ) -> Result<bool> {
        let mut looping = false;
        let mut batch: Vec<Prepared> = vec![];
        s.live().calls = calls.len();
        // What was thought of together with a plan does not know the answer.
        let mut proposed = false;
        for call in calls {
            if proposed {
                let m = "NOT EXECUTED: a plan was proposed before this call. Decide anew with the answer to it.";
                batch.push(Prepared { call, outcome: Prep::Answer(ToolOutput::text(m).error(true)) });
                continue;
            }
            let again = repeats.next(&call.name, &call.arguments);
            looping |= again.hopeless;
            let p = if let Some(m) = again.refused {
                Prepared { call, outcome: Prep::Answer(ToolOutput::text(m).error(true)) }
            } else {
                // Finish pending reads first if this one may prompt or change something.
                let ctx = self.ctx(s, ui, cancel, &call);
                let quiet = self.registry.get(&call.name, &s.workspace).is_some_and(|t| {
                    !t.in_order && call.arguments.is_object() && !t.assessment(&call.arguments, &ctx).mutates
                });
                if !quiet {
                    self.flush(s, &mut batch, repeats, ui, cancel).await?;
                }
                self.prepare(s, call, ui, cancel).await?
            };
            proposed = p.call.name == PROPOSE && matches!(p.outcome, Prep::Run { .. }) && s.planning();
            let alone = matches!(&p.outcome, Prep::Run { mutates, tool, .. } if *mutates || tool.in_order);
            batch.push(p);
            if alone || batch.len() >= self.config.agent.max_parallel_tools {
                self.flush(s, &mut batch, repeats, ui, cancel).await?;
            }
        }
        self.flush(s, &mut batch, repeats, ui, cancel).await?;
        Ok(looping)
    }

    pub(super) fn ctx(
        self: &Arc<Self>,
        s: &Arc<Session>,
        ui: &Arc<dyn Ui>,
        cancel: &CancellationToken,
        call: &ToolCall,
    ) -> ToolCtx {
        ToolCtx {
            rt: self.clone(),
            session: s.clone(),
            ui: ui.clone(),
            cancel: cancel.clone(),
            call_id: call.id.clone(),
        }
    }

    /// Validate and authorize one call, and record that it is about to start.
    pub(super) async fn prepare(
        self: &Arc<Self>,
        s: &Arc<Session>,
        call: ToolCall,
        ui: &Arc<dyn Ui>,
        cancel: &CancellationToken,
    ) -> Result<Prepared> {
        let fail = |call: ToolCall, m: String| {
            ui.event(AgentEvent::ToolFinished {
                call_id: call.id.clone(),
                tool: call.name.clone(),
                ok: false,
                preview: text::fit(m.lines().next().unwrap_or(""), 300),
                lines: 1,
                brief: String::new(),
                diff: false,
                duration_ms: 0,
            });
            Ok(Prepared { call, outcome: Prep::Answer(ToolOutput::text(m).error(true)) })
        };
        if cancel.is_cancelled() {
            return fail(call, CANCELLED.into());
        }
        if call.name.starts_with("mcp__")
            && self.registry.get(&call.name, &s.workspace).is_none()
            && let Err(e) = self.mcp.wait_for(self, s, &call.name, cancel).await
        {
            let mut p = fail(call, e.to_string())?;
            if crate::mcp::outside(&e)
                && let Prep::Answer(o) = &mut p.outcome
            {
                o.text = prompt::untrusted("mcp", &o.text);
            }
            return Ok(p);
        }
        let Some(tool) = self.registry.get(&call.name, &s.workspace) else {
            let near: Vec<String> =
                self.registry.search(&call.name, 3, &s.workspace).iter().map(|t| t.name.clone()).collect();
            let m = format!(
                "There is no tool named {:?}. Similar: {}. Use tool_search to find tools.",
                call.name,
                near.join(", ")
            );
            return fail(call, m);
        };
        if let Some(raw) = &call.invalid {
            let m = format!("The arguments are not a valid JSON object: {}", text::fit(raw, 300));
            return fail(call, m);
        }
        if let Err(e) = tool.validate(&call.arguments) {
            // The model may have guessed the schema of a tool it has not loaded.
            s.live().activated.insert(tool.name.clone());
            let m = format!("Invalid arguments: {e}\nExpected schema: {}", tool.schema);
            return fail(call, m);
        }
        let ctx = self.ctx(s, ui, cancel, &call);
        let a = tool.assessment(&call.arguments, &ctx);
        let summary = redact(&a.summary);
        let exec_id = new_id("exe");
        let record = |status: &str, note: &str| {
            let denied = if status == "denied" { s.live().turn.as_ref().map(|t| t.id.clone()) } else { None };
            self.db.record_execution(
                denied.as_deref(),
                "INSERT INTO tool_executions(id,session_id,call_id,tool,risk,mutates,args,status,summary,started_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![
                    exec_id, s.id, call.id, tool.name, a.risk.to_string(), a.mutates,
                    text::truncate_middle(&healix_core::redact::redact_json(&call.arguments).to_string(), 8000).0,
                    status, format!("{summary}{note}"), now()
                ],
            )
        };
        let audit = |action: &str, extra: Value| {
            self.db.audit(
                &ctx.actor(),
                action,
                &tool.name,
                &json!({"summary": summary, "risk": a.risk, "profile": s.permission(), "detail": extra}),
            )
        };
        // Asked anew each time, because the answer may change meanwhile.
        let judge = || self.judge(s, &tool, &a);
        // What is denied must not tell whether a file is there.
        if self.tool_allowed(s, &tool.name)
            && !matches!(judge(), Decision::Deny { .. })
            && let Some(m) = crate::tools::exec::no_such_program(&tool.name, &call.arguments, &ctx)
        {
            return fail(call, m);
        }
        let (mut by_hook, mut granted);
        let mut waits = None;
        let mut automatic = None;
        let denied = loop {
            granted = false;
            let decision = if self.tool_allowed(s, &tool.name) {
                judge()
            } else {
                Decision::Deny { reason: format!("tool {} is not available in this session", tool.name) }
            };
            // Nothing is asked about what the policy forbids in any case.
            let (hook, lost) = if matches!(decision, Decision::Deny { .. }) {
                (None, None)
            } else {
                let input = crate::hooks::tool_input(&call);
                let o = self.hooks(s, "PreToolUse", &tool.name, Some(&a), input, ui, cancel).await;
                (o.verdict, o.lost)
            };
            by_hook = matches!(hook, Some(crate::policy::HookVerdict::Deny(_)));
            break match self.policy.conclude(decision, hook, a.risk) {
                Decision::Allow => None,
                Decision::Deny { reason } => Some(refusal(&reason, s)),
                Decision::Ask { risk, reason, always } => {
                    let scope = self.policy.for_session(&a, &s.workspace).filter(|_| risk < Risk::R4 && !always);
                    let edits = scope.as_deref() == Some(FILE_EDITS) && risk <= Risk::R2 && s.live().accept_edits;
                    if edits || scope.as_ref().is_some_and(|sc| s.live().allowed.contains(sc)) {
                        break None;
                    }
                    // An edit always needs a previous read. Consult only this
                    // session's record so an unread path reveals no existence
                    // information. The tool still checks the contents at use.
                    if tool.name == "edit" && a.writes.first().is_some_and(|p| !s.live().seen.contains_key(p)) {
                        break Some(Said::new("e.edit_requires_read").text(self.config.language.interface()));
                    }
                    let op = Op::of(&ctx, &tool, &call.arguments, &a, risk, &reason).await;
                    // What a hook or a rule wants to be asked is not answered in advance.
                    if !always && self.granted(&ctx, &op, &call.arguments)?.is_some() {
                        granted = true;
                        break None;
                    }
                    match self.ask_operator(&ctx, &tool, &call.arguments, &a, &op, always, scope, lost).await? {
                        Answer::Yes => None,
                        Answer::Automatic(ticket) => {
                            automatic = Some(ticket);
                            None
                        }
                        Answer::Granted => {
                            granted = true;
                            None
                        }
                        Answer::No(why) => Some(why),
                        Answer::Later { id, why } => {
                            waits = Some(id);
                            Some(why)
                        }
                        Answer::Again => continue,
                    }
                }
            };
        };
        // A hook or a person may have taken their time, and planning or a lower
        // level may have begun meanwhile. What was allowed before does not
        // count then.
        let denied = denied.or_else(|| match judge() {
            Decision::Deny { reason } => Some(refusal(&reason, s)),
            _ => None,
        });
        // Hooks that were interrupted have not said that it may run.
        let denied = denied.or_else(|| cancel.is_cancelled().then(|| CANCELLED.into()));
        if let Some(why) = denied {
            record("denied", "")?;
            audit("tool.denied", json!(why))?;
            // Not what a person or a hook has just decided themselves.
            if why.starts_with("NOT APPROVED") || why.starts_with(REFUSED) && !by_hook {
                let mut input = crate::hooks::tool_input(&call);
                input["reason"] = json!(why);
                // It is still open for a person.
                if let Some(id) = waits {
                    input["approval_id"] = json!(id);
                }
                self.tell_hooks(Some(s), "PermissionDenied", &tool.name, Some(&a), input);
            }
            return fail(call, why);
        }
        // With a grant this is only known when it starts.
        if !granted && (a.mutates || a.risk > Risk::R0) {
            self.not_open_any_more(&ctx, &tool.name, &call.arguments)?;
        }
        // Written before the call runs, so that a crash leaves evidence of it.
        record("started", "")?;
        if a.mutates || a.risk > Risk::R0 {
            audit("tool.start", Value::Null)?;
        }
        ui.event(AgentEvent::ToolStarted {
            call_id: call.id.clone(),
            tool: tool.name.clone(),
            summary: summary.clone(),
            risk: a.risk.to_string(),
        });
        Ok(Prepared {
            call,
            outcome: Prep::Run { tool, exec_id, mutates: a.mutates, summary, granted, automatic, alters: a.alters },
        })
    }

    /// What the policy says about a call at this moment.
    pub(crate) fn judge(&self, s: &Session, tool: &Tool, a: &Assessment) -> Decision {
        if a.also.iter().any(|n| crate::policy::listed(&s.settings.deny_tools, n)) {
            return Decision::Deny { reason: format!("tool {} is not available in this session", tool.name) };
        }
        match s.planning() {
            true => self.policy.decide_planning(&tool.name, a, &s.workspace),
            false => self.policy.decide(&tool.name, a, s.permission(), &s.workspace),
        }
    }

    /// Obtain an operator's decision. `lost`: it is only asked because an allowed
    /// hook does not run, since that decision about the hooks.
    #[allow(clippy::too_many_arguments)]
    async fn ask_operator(
        &self,
        ctx: &ToolCtx,
        tool: &Tool,
        args: &Value,
        a: &Assessment,
        op: &Op,
        always: bool,
        scope: Option<String>,
        lost: Option<String>,
    ) -> Result<Answer> {
        let (risk, summary, reason) = (op.risk, op.summary.as_str(), op.reason.as_str());
        let fp = fingerprint(&tool.name, args, &ctx.session.workspace);
        let caller = crate::grants::Caller::of(&ctx.session);
        let task = caller.task.as_deref().unwrap_or("");
        // Whoever said yes later has not seen another reason to ask.
        let same = always.then_some(reason);
        if self.db.use_late_approval(&fp, &caller.session, caller.attended, task, op.files(), same)? {
            return Ok(Answer::Yes);
        }
        let ask = Decision::Ask { risk, reason: reason.into(), always };
        let mut mandatory = always;
        match self.hooks_answer(ctx, &tool.name, args, a, ask).await? {
            Some(Decision::Allow) => return Ok(Answer::Yes),
            Some(Decision::Deny { reason }) => return Ok(Answer::No(format!("DENIED by a hook: {reason}"))),
            Some(Decision::Ask { always: true, .. }) => mandatory = true,
            _ => {}
        }
        if let Some(why) = self.undecided(ctx, a)? {
            return Ok(Answer::No(why));
        }
        let ttl = Duration::from_secs(self.config.policy.approval_timeout_secs);
        // The same call again while its request is still open.
        let open = "SELECT reason, context FROM approvals WHERE session_id=?1 AND fingerprint=?2 AND status='pending' AND expires_at>?3";
        let before = self.db.row(open, [ctx.session.id.as_str(), &fp, &now()])?;
        if let Some((ticket, reject)) = Ticket::current(&ctx.session) {
            if before.is_none()
                && !mandatory
                && lost.is_none()
                && op.files().is_some()
                && self.policy.automatic(&ticket.scope, &ctx.session, &tool.name, args, a, risk)
            {
                return Ok(Answer::Automatic(ticket));
            }
            if reject {
                self.auto_refused(ctx, tool, "outside_scope")?;
                return Ok(Answer::No("NOT APPROVED: outside the confirmed scope. Do not retry. Continue independent work and report what was blocked.".into()));
            }
        }
        let known = before.as_ref().is_some_and(|b| b["reason"] == reason);
        let put_off = before.filter(|b| b["context"]["deferred"] == true);
        let id = self.db.request_approval(
            &ctx.session.id,
            ctx.session.incident.as_deref(),
            &tool.name,
            args,
            &risk.to_string(),
            &fp,
            reason,
            // The call decides how long it waits. An answer counts until then.
            ttl + Duration::from_secs(30),
        )?;
        self.requested(ctx, a, &id);
        let req = ApprovalRequest {
            id: id.clone(),
            tool: tool.name.clone(),
            summary: summary.into(),
            risk: risk.to_string(),
            reason: reason.into(),
            args: healix_core::redact::redact_json(args),
            can_remember: scope.is_some(),
        };
        // What an operator needs to judge the request from anywhere.
        let diff = {
            let (c, name, a) = (ctx.clone(), tool.name.clone(), args.clone());
            let work = move || crate::tools::files::proposed(&c, &name, &a);
            let limit = Duration::from_secs(10);
            healix_platform::sys::with_deadline(limit, &ctx.cancel, work).await.ok().flatten().map(|d| redact(&d))
        };
        let attempt = ctx.session.live().turn.as_ref().and_then(|turn| turn.attempt);
        let context = json!({"attempt": attempt, "diff": diff, "host": self.host.hostname, "user": healix_platform::sys::username(), "privileged": self.host.privileged,
            "workspace": ctx.session.workspace.display().to_string(), "summary": summary, "rememberable": scope.is_some(),
            "operation": (!always).then_some(op), "caller": caller, "lost": lost, "known": known,
            "grantable": !always && op.grantable(), "loads": op.loads, "files": op.files(), "similar": op.similar().filter(|_| !always)});
        self.db.exec("UPDATE approvals SET context=?2 WHERE id=?1", params![id, context.to_string()])?;
        // What earlier work has left open stays so if this one is cancelled.
        let cancelled = || -> Result<Answer> {
            match &put_off {
                Some(b) => drop(self.db.exec(
                    "UPDATE approvals SET reason=?2, context=?3 WHERE id=?1 AND status='pending'",
                    params![id, b["reason"].as_str(), b["context"].to_string()],
                )?),
                None => {
                    if self.db.decide_approval(&id, false, "cancelled")? {
                        ctx.ui.event(AgentEvent::ApprovalWithdrawn { id: id.clone() });
                    }
                }
            }
            Ok(Answer::No("NOT EXECUTED: cancelled while waiting for approval.".into()))
        };
        let me = healix_platform::sys::username();
        let answer = tokio::select! {
            a = ctx.ui.approve(&req) => a,
            _ = ctx.cancel.cancelled() => return cancelled(),
        };
        match answer {
            Approval::Once | Approval::Session => {
                if answer == Approval::Session
                    && let Some(sc) = scope
                {
                    ctx.session.live().allowed.insert(sc);
                }
                self.db.decide_approval(&id, true, &me)?;
                self.db.use_approval(&id)?;
                return Ok(Answer::Yes);
            }
            Approval::Deny => {
                self.db.decide_approval(&id, false, &me)?;
                return Ok(Answer::No(
                    "DENIED by the operator. Ask what they would prefer instead of retrying.".into(),
                ));
            }
            Approval::Unavailable => {}
        }
        ctx.ui.event(AgentEvent::ApprovalPending {
            id: id.clone(),
            tool: tool.name.clone(),
            summary: summary.into(),
            risk: risk.to_string(),
            reason: reason.into(),
        });
        let unanswered = ctx.session.live().turn.as_ref().is_some_and(|t| t.unanswered.load(SeqCst));
        if (unanswered || put_off.is_some() && !caller.attended)
            && let Some(later) = self.defer(ctx, &id, op, always, false)?
        {
            return Ok(later);
        }
        // The request may stay open for longer than this call waits.
        let until = Instant::now() + ttl;
        // Wait for a decision made elsewhere, e.g. `approval approve`.
        loop {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(500)) => {}
                _ = ctx.cancel.cancelled() => return cancelled(),
            }
            match self.db.approval_status(&id)?.as_str() {
                // Before anything else is made of it: the reason to ask may be gone.
                "pending" | "expired"
                    if lost
                        .as_ref()
                        .is_some_and(|l| crate::project_hooks::decided_since(&self.db, &ctx.session.workspace, l)) =>
                {
                    if self.db.withdraw_approval(&id, HOOKS_DECIDED)? {
                        ctx.ui.event(AgentEvent::ApprovalWithdrawn { id });
                        return Ok(Answer::Again);
                    }
                }
                "pending" if Instant::now() < until => {}
                "approved" if self.db.use_approval(&id)? => {
                    if self.db.count("SELECT remember FROM approvals WHERE id=?1", [&id])? != 0
                        && let Some(sc) = scope
                    {
                        ctx.session.live().allowed.insert(sc);
                    }
                    return Ok(Answer::Yes);
                }
                "settled" => return Ok(Answer::Granted),
                "denied" => {
                    let row = self.db.row("SELECT context FROM approvals WHERE id=?1", [&id])?.unwrap_or_default();
                    let context = &row["context"];
                    if context["stop_task"] == 1 {
                        ctx.cancel.cancel();
                    }
                    if let Some(reason) = context["denial_reason"].as_str().filter(|r| !r.is_empty()) {
                        return Ok(Answer::No(format!(
                            "DENIED by the operator. Reason (not permission): {reason}\nDo not retry this action or work around this refusal. Continue independent work."
                        )));
                    }
                    return Ok(Answer::No(
                        if context["nobody"] == true { NOBODY } else { "DENIED by the operator." }.into(),
                    ));
                }
                // The same call elsewhere has used the answer up.
                "used" => return Ok(Answer::Again),
                _ => {
                    // Unless somebody has answered at this moment.
                    if let Some(later) = self.defer(ctx, &id, op, always, true)? {
                        return Ok(later);
                    }
                }
            }
        }
    }

    fn auto_refused(&self, ctx: &ToolCtx, tool: &Tool, reason: &str) -> Result<()> {
        if let Some(t) = &mut ctx.session.live().turn {
            t.auto_blocked = true;
        }
        // Other tools can have names supplied by an external server.
        let name = match tool.name.as_str() {
            "write" | "edit" | "exec" => tool.name.as_str(),
            _ => "other",
        };
        self.db.audit(&ctx.actor(), "auto.refused", &ctx.session.id, &json!({"tool":name,"reason":reason}))?;
        Ok(())
    }

    pub(super) async fn flush(
        self: &Arc<Self>,
        s: &Arc<Session>,
        batch: &mut Vec<Prepared>,
        repeats: &mut Repeats,
        ui: &Arc<dyn Ui>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let work = std::mem::take(batch).into_iter().map(|p| async move {
            let ran = match &p.outcome {
                Prep::Run { mutates, .. } => Some(*mutates),
                Prep::Answer(_) => None,
            };
            let out = match p.outcome {
                Prep::Answer(o) => o,
                Prep::Run { tool, exec_id, summary, granted, automatic, mutates, alters } => {
                    let ctx = self.ctx(s, ui, cancel, &p.call);
                    let mut refused = match granted {
                        true => self.start_granted(&ctx, &tool, &p.call.arguments, &exec_id).await?,
                        false => None,
                    };
                    let mut kept = vec![];
                    if refused.is_none() && !alters.is_empty() {
                        match keep_files(&ctx, alters).await {
                            Ok(k) => kept = k,
                            Err(e) => refused = Some(format!("NOT EXECUTED: {e:#}")),
                        }
                    }
                    let before = match mutates && matches!(&*tool.name, "exec" | "shell" | "terminal") {
                        true => look_before(&ctx).await,
                        false => None,
                    };
                    let mut spec = None;
                    if let Some(ticket) = automatic {
                        match ticket.start(&ctx, &tool, &p.call.arguments).await {
                            Some(cmd) => {
                                spec = cmd;
                                // Label a decision policy already made. Never log argv or paths.
                                let reason = match tool.name.as_str() {
                                    "write" => "write",
                                    "edit" => "edit",
                                    "exec" if p.call.arguments["program"] == "cargo" => "cargo",
                                    "exec" if p.call.arguments["program"] == "npm" => "npm",
                                    _ => "used",
                                };
                                self.db.audit(
                                    &ctx.actor(),
                                    "auto.used",
                                    &s.id,
                                    &json!({"tool":tool.name,"task":ticket.task,"reason":reason}),
                                )?;
                            }
                            None => {
                                self.auto_refused(&ctx, &tool, "scope_changed")?;
                                refused = Some("NOT EXECUTED: the confirmed scope changed.".into());
                            }
                        }
                    }
                    if let Some(why) = refused {
                        let sql = "UPDATE tool_executions SET status='denied', finished_at=?2 WHERE id=?1";
                        let denied = s.live().turn.as_ref().map(|t| t.id.clone());
                        self.db.record_execution(denied.as_deref(), sql, params![exec_id, now()])?;
                        ui.event(AgentEvent::ToolFinished {
                            call_id: p.call.id.clone(),
                            tool: tool.name.clone(),
                            ok: false,
                            preview: why.clone(),
                            lines: 1,
                            brief: String::new(),
                            diff: false,
                            duration_ms: 0,
                        });
                        return Ok((p.call, ToolOutput::text(why).error(true), None));
                    }

                    let out = self.invoke(s, &p.call, &tool, &exec_id, &summary, ui, cancel, spec).await;
                    look_after(&ctx, before, kept).await;
                    out?
                }
            };
            Ok::<_, anyhow::Error>((p.call, out, ran))
        });
        for r in futures::future::join_all(work).await {
            let (call, out, ran) = r?;
            if let Some(mutates) = ran {
                repeats.done(&call.name, &call.arguments, mutates, !out.is_error, &out.text);
            }
            self.sessions.append(
                &s.id,
                &Message::Tool { call_id: call.id, name: call.name, content: out.text, is_error: out.is_error },
            )?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn perform(
        self: &Arc<Self>,
        s: &Arc<Session>,
        call: &ToolCall,
        tool: &Tool,
        exec_id: &str,
        summary: &str,
        ui: &Arc<dyn Ui>,
        cancel: &CancellationToken,
        spec: Option<ExecSpec>,
    ) -> Result<ToolOutput> {
        let t = Instant::now();
        let ctx = self.ctx(s, ui, &cancel.child_token(), call);
        let inner = ctx.cancel.clone();
        // Tools with their own `timeout_secs` argument get a little longer
        // than they ask for, so that they can report the timeout themselves.
        let own = call.arguments["timeout_secs"].as_u64().unwrap_or(0).min(self.config.execution.max_timeout_secs);
        let limit = tool.timeout.max(Duration::from_secs(own + 15));
        // A separate task contains panics to this one call.
        let mut job = match spec {
            Some(cmd) => {
                let (name, summary) = (tool.name.clone(), summary.to_string());
                tokio::spawn(async move { tools::exec::run(&ctx, cmd, &name, &summary, None).await })
            }
            None => tokio::spawn(tool.call(call.arguments.clone(), ctx)),
        };
        let r = tokio::select! {
            r = &mut job => r.unwrap_or_else(|e| Err(anyhow::anyhow!("the tool crashed: {e}"))),
            _ = tokio::time::sleep(limit) => {
                inner.cancel();
                if tokio::time::timeout(Duration::from_secs(10), &mut job).await.is_err() { job.abort(); }
                Err(anyhow::anyhow!("timed out after {}s", limit.as_secs()))
            }
        };
        let mut out = r.unwrap_or_else(|e| ToolOutput::text(format!("Error: {e:#}")).error(true));
        let program = matches!(tool.name.as_str(), "shell" | "exec");
        if let Some((stdout, stderr)) = out.stderr_at.and_then(|at| out.text.split_at_checked(at)) {
            let stdout = redact(stdout);
            out.stderr_at = Some(stdout.len());
            out.text = stdout + &redact(stderr);
        } else {
            out.text = redact(&out.text);
        }
        let is_diff = !out.diff.is_empty();
        let whole = if is_diff { redact(&out.diff) } else { out.text.clone() };
        // A change is what people look at; of other results a part will do.
        let (lines, bytes) = if is_diff { (400, 32_000) } else { (60, 6000) };
        let preview = if program {
            out.program_preview(32_000).0
        } else {
            let preview = whole.lines().take(lines).collect::<Vec<_>>().join("\n");
            text::truncate_middle(&preview, bytes).0
        };
        let mut max = self.config.agent.max_result_bytes;
        let (task, calls) = {
            let l = s.live();
            (l.task.clone(), l.calls)
        };
        if let Ok(room) = context::room(self, Some(s), s.settings.model.as_deref(), &task) {
            max = max.min(room.result(calls));
        }
        let (page, all) = (out.page.take(), out.text.len() <= max);
        if !all {
            let file = self.paths.artifacts().join(format!("{exec_id}.txt"));
            std::fs::write(&file, &out.text).with_context(|| format!("saving {}", file.display()))?;
            let short = match &page {
                Some(p) => p.fit(&out.text, max),
                None if program => {
                    let (short, at) = out.program_preview(max);
                    out.stderr_at = at;
                    short + "\n"
                }
                None => text::truncate_middle(&out.text, max).0 + "\n",
            };
            out.text = format!(
                "{short}[Full output, {} bytes: {}. Use read or grep on that file.]",
                out.text.len(),
                file.display()
            );
        }
        if let Some(p) = page {
            let (shown, note) = p.note(&out.text, all);
            if !note.is_empty() {
                out.text.push_str(if out.text.ends_with('\n') { "" } else { "\n" });
                out.text.push_str(&note);
            }
            if shown.1 < p.lines.1 {
                out.brief = format!("lines {}-{} of {}", shown.0, shown.1, p.total);
            }
            let mut live = s.live();
            let seen = p.seen(live.seen.get(&p.path), shown);
            live.seen.insert(p.path, seen);
        }
        let ms = t.elapsed().as_millis() as u64;
        ui.event(AgentEvent::ToolFinished {
            call_id: call.id.clone(),
            tool: tool.name.clone(),
            ok: !out.is_error,
            preview,
            lines: whole.lines().count(),
            brief: redact(&out.brief),
            diff: is_diff,
            duration_ms: ms,
        });
        self.db.exec(
            "UPDATE tool_executions SET status=?2, duration_ms=?3, finished_at=?4 WHERE id=?1",
            params![exec_id, if out.is_error { "error" } else { "ok" }, ms as i64, now()],
        )?;
        tracing::info!(session = %s.id, tool = %tool.name, ok = !out.is_error, ms, "{summary}");
        Ok(out)
    }

    /// Run a call and prepare its result for the model.
    #[allow(clippy::too_many_arguments)]
    async fn invoke(
        self: &Arc<Self>,
        s: &Arc<Session>,
        call: &ToolCall,
        tool: &Tool,
        exec_id: &str,
        summary: &str,
        ui: &Arc<dyn Ui>,
        cancel: &CancellationToken,
        spec: Option<ExecSpec>,
    ) -> Result<ToolOutput> {
        let mut out = self.perform(s, call, tool, exec_id, summary, ui, cancel, spec).await?;
        if out.untrusted {
            out.text = prompt::untrusted(&tool.name, &out.text);
        }
        let event = if out.is_error { "PostToolUseFailure" } else { "PostToolUse" };
        let a = tool.assessment(&call.arguments, &self.ctx(s, ui, cancel, call));
        let mut input = crate::hooks::tool_input(call);
        input[if out.is_error { "error" } else { "tool_response" }] = json!(out.text);
        let o = self.hooks(s, event, &tool.name, Some(&a), input, ui, cancel).await;
        for t in o.block.iter().chain(&o.context) {
            out.text.push('\n');
            out.text.push_str(&prompt::untrusted("hook", &redact(t)));
        }
        Ok(out)
    }

    /// Run a command line that the operator typed. They have decided by typing
    /// it, so nothing is asked; what the policy forbids stays forbidden.
    pub async fn operator_shell(
        self: &Arc<Self>,
        s: &Arc<Session>,
        command: &str,
        user: &str,
        cancel: &CancellationToken,
    ) -> Result<ToolOutput> {
        self.operator_shell_live(s, command, user, cancel, Arc::new(crate::ui::QuietUi)).await
    }

    /// The same operator command with a local observer for its lifetime.
    pub async fn operator_shell_live(
        self: &Arc<Self>,
        s: &Arc<Session>,
        command: &str,
        user: &str,
        cancel: &CancellationToken,
        ui: Arc<dyn Ui>,
    ) -> Result<ToolOutput> {
        let tool = self.registry.get("shell", &s.workspace).context("there is no shell tool")?;
        let call = ToolCall {
            id: new_id("call"),
            name: tool.name.clone(),
            arguments: json!({"command": command, "timeout_secs": self.config.execution.max_timeout_secs}),
            invalid: None,
        };
        let ctx = self.ctx(s, &ui, cancel, &call);
        let a = tool.assessment(&call.arguments, &ctx);
        let summary = redact(&a.summary);
        let mut decision = self.policy.decide(&tool.name, &a, s.permission(), &s.workspace);
        if !matches!(decision, Decision::Deny { .. }) {
            let hook =
                self.hooks(s, "PreToolUse", &tool.name, Some(&a), crate::hooks::tool_input(&call), &ui, cancel).await;
            decision = self.policy.conclude(decision, hook.verdict, a.risk);
        }
        let detail = json!({"summary": summary, "risk": a.risk, "session": s.id});
        let actor = format!("user:{user}");
        if let Decision::Deny { reason } = decision {
            self.db.audit(&actor, "shell.denied", &tool.name, &detail)?;
            anyhow::bail!("not run: {reason}");
        }
        let id = new_id("exe");
        self.db.exec(
            "INSERT INTO tool_executions(id,session_id,call_id,tool,risk,mutates,args,status,summary,started_at) VALUES(?1,?2,?3,?4,?5,?6,?7,'started',?8,?9)",
            params![
                id, s.id, call.id, tool.name, a.risk.to_string(), a.mutates,
                healix_core::redact::redact_json(&call.arguments).to_string(), summary, now()
            ],
        )?;
        self.db.audit(&actor, "shell.start", &tool.name, &detail)?;
        self.perform(s, &call, &tool, &id, &summary, &ui, cancel, None).await
    }
}

/// Keep what a command may remove or replace, if it is still as it was when
/// that was allowed.
async fn keep_files(c: &ToolCtx, files: BTreeMap<PathBuf, bool>) -> Result<Vec<(i64, PathBuf)>> {
    let c2 = c.clone();
    let made = c.session.live().made.clone();
    with_deadline(FS_LIMIT, &c.cancel, move || {
        let mut out = vec![];
        for (p, writes) in files {
            let kept = match made.now(&p) {
                Now::Absent if !writes => continue,
                Now::Absent | Now::Ours => crate::undo::keep_going(&c2, &p),
                Now::Other => Err(anyhow::anyhow!("{} was changed meanwhile", p.display())),
            };
            match kept {
                Ok(id) => out.push((id, p)),
                Err(e) => {
                    out.iter().for_each(|(id, _)| crate::undo::forget(&c2, *id));
                    return Err(e);
                }
            }
        }
        Ok(out)
    })
    .await?
}

async fn look_before(c: &ToolCtx) -> Option<(u32, Before)> {
    if !healix_platform::file::MARKS {
        return None;
    }
    let generation = c.rt.procs.quiet_generation()?;
    let (ws, made) = (c.session.workspace.clone(), c.session.live().made.clone());
    with_deadline(LOOK, &c.cancel, move || Before::new(&ws, &made)).await.ok().map(|b| (generation, b))
}

/// Whatever became of the command. If the disk does not answer, nothing counts
/// as made by the session.
async fn look_after(c: &ToolCtx, before: Option<(u32, Before)>, kept: Vec<(i64, PathBuf)>) {
    let on = CancellationToken::new();
    if !kept.is_empty() {
        let c2 = c.clone();
        let work = move || {
            for (id, p) in kept {
                if let Err(e) = crate::undo::settle(&c2, id, &p) {
                    tracing::warn!("what a command left is not recorded: {e:#}");
                }
            }
        };
        if let Err(e) = with_deadline(FS_LIMIT, &on, work).await {
            tracing::warn!("what a command left is not recorded: {e:#}");
        }
    }
    if healix_platform::file::MARKS {
        let Some((generation, b)) = before else { return };
        // A promoted command or a concurrent job may still be changing
        // the workspace. In doubt never infer ownership from the scan.
        if c.rt.procs.quiet_generation() == Some(generation) {
            let made = with_deadline(LOOK, &on, move || b.after()).await.unwrap_or_default();
            if c.rt.procs.quiet_generation() == Some(generation) {
                c.session.live().made = made;
            }
        }
    }
}
