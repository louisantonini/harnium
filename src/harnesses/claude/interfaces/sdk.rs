// The SDK manifest maps this release to the target CLI. Query methods require an SDK query.
// Excluded top-level SDK exports (in-process host builders or pure helpers, not harness/session
// operations): createSdkMcpServer, filterEscalatingDefaultMode, foldSessionSummary,
// matchDeniedModels, tool.
macro_rules! query {
    ($name:literal,$method:ident,$effect:literal $(,$alias:literal)?) => {
        Operation::discovered(
            $name,
            $effect,
            concat!(
                "@anthropic-ai/claude-agent-sdk@0.3.332/sdk.d.ts#Query.",
                stringify!($method)
                $(," · ",$alias)?
            ),
        )
    };
}

macro_rules! export {
    ($name:literal,$func:ident,$effect:literal $(,$alias:literal)?) => {
        Operation::discovered(
            $name,
            $effect,
            concat!(
                "@anthropic-ai/claude-agent-sdk@0.3.332/sdk.d.ts#",
                stringify!($func)
                $(," · ",$alias)?
            ),
        )
    };
}
