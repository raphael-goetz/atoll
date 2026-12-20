//! Remote dispatch shares the CLI's input parsing with local registry calls.

use std::{
    env,
    io::{self, IsTerminal, Write},
};

use atoll_client::Client;
use atoll_ops::Call;
use atoll_types::{ApiError, CallRequest, Cursor, ErrorCode, Mode, Plan};
use clap::ArgMatches;
use serde_json::Value;

use crate::invalid;

pub(super) struct Remote {
    client: Client,
    staff_session: bool,
}

impl Remote {
    pub(super) fn from_args(args: &ArgMatches) -> Result<Option<Self>, ApiError> {
        let option = |flag, key| {
            args.get_one::<String>(flag)
                .cloned()
                .or_else(|| env::var(key).ok())
        };
        let token = option("token", "ATOLL_TOKEN");
        let session = env::var("ATOLL_SESSION").ok();
        let Some(server) = option("server", "ATOLL_SERVER") else {
            if token.is_some() || session.is_some() || args.contains_id("scope") {
                return Err(invalid(
                    "Supply --server or ATOLL_SERVER for remote operations",
                ));
            }
            return Ok(None);
        };
        let mut client = Client::new(&server)?;
        // Token issuance is a staff operation at installation scope. The
        // requested delegation scope belongs in the typed operation input.
        if args.subcommand_name() != Some("agent")
            && let Some(raw) = args.get_one::<String>("scope")
        {
            client = client
                .with_scope(serde_json::from_str(raw).map_err(|_| invalid("Invalid scope JSON"))?);
        }
        let mut staff_session = false;
        match (token, session) {
            (Some(_), Some(_)) => return Err(invalid("Choose an API token or a staff session")),
            (Some(token), None) => client = client.bearer(token),
            (None, Some(session)) => {
                staff_session = true;
                client = client.cookie(session);
            }
            (None, None) => {}
        }
        Ok(Some(Self {
            client,
            staff_session,
        }))
    }

    pub(super) async fn catalog(&self) -> Result<Value, ApiError> {
        serde_json::to_value(self.client.discover().await?)
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Cannot serialize operation metadata"))
    }

    pub(super) async fn invoke(
        self,
        name: &str,
        args: &ArgMatches,
        call: Call,
    ) -> Result<Value, ApiError> {
        let request = CallRequest {
            input: call.input,
            mode: call.mode,
            plan_id: call.plan_id,
            idempotency_key: args
                .get_one::<String>("idempotency-key")
                .map(|s| s.parse().map_err(|_| invalid("Invalid idempotency key")))
                .transpose()?,
            cursor: args.get_one::<String>("cursor").map(Cursor::new),
        };
        if args.get_flag("review") {
            return self.review(name, request).await;
        }
        self.send(name, &request).await
    }

    pub(super) async fn review(
        mut self,
        name: &str,
        mut request: CallRequest,
    ) -> Result<Value, ApiError> {
        if !self.staff_session || !io::stdin().is_terminal() || !io::stderr().is_terminal() {
            return Err(ApiError::new(
                ErrorCode::Forbidden,
                "Review requires a staff session and an interactive terminal",
            ));
        }
        let plan = self.client.plan(name, &request.input).await?;
        confirm(name, &plan)?;
        self.client = self.client.confirm(&plan.digest);
        request.mode = Mode::Apply;
        request.plan_id = Some(plan.plan_id);
        self.send(name, &request).await
    }

    async fn send(&self, name: &str, request: &CallRequest) -> Result<Value, ApiError> {
        serde_json::to_value(self.client.invoke::<Value>(name, request).await?)
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Cannot serialize operation result"))
    }
}

fn confirm(name: &str, plan: &Plan) -> Result<(), ApiError> {
    let failed = |_| invalid("Unable to read or display the confirmation");
    let mut terminal = io::stderr().lock();
    writeln!(terminal, "Review {name}").map_err(failed)?;
    serde_json::to_writer_pretty(&mut terminal, plan)
        .map_err(|_| invalid("Cannot display plan"))?;
    write!(terminal, "\nType apply to confirm this plan > ").map_err(failed)?;
    terminal.flush().map_err(failed)?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer).map_err(failed)?;
    if answer.trim() != "apply" {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "Plan was not confirmed",
        ));
    }
    Ok(())
}
