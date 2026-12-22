# harnctl specification

## Contracts and design

- Native handoff gives the original interactive client direct access to the caller’s terminal.
- Native resumption continues a saved conversation in a new client process.
- Attachment connects to a running client or daemon.
- Callers own policy, target selection, coordination and persistent application state.
- Each invocation must work without state retained by harnctl from previous invocations.
- Keep inspection read-only.
- Make targets and persistent effects explicit.
- Run persistent processes only when the interface requires them.
- Keep independently callable native interfaces separately addressable.
- Use custom instrumentation only for gaps in provider interfaces, with an explicit target, explicit lifetime and temporary setup.
- Keep native catalog data and verification tools outside the executable.
- Derive dispatch, help, discovery and shell completions from the same binding and parser declarations.
- Help and completion generation must never invoke a harness.

## Interfaces, bindings and receipts

- A binding exposes an operation or command parameter identified by `(harness, interface, id)`.
- Bindings must not invoke other bindings.
- Native and derived bindings must reuse the same implementation of each native operation they share.
- Parameter bindings inherit the command’s implementation and have independent catalog classifications.
- Document every command and input consistently in help and discovery, including the constraints enforced by validation.
- Execution receipts identify the harness, interface and binding.

## Catalog

```text
Harness
└── Interface
    ├── Native entry → 0 or 1 binding
    └── Derived ID   → 1 binding
```

- **If harnctl disappeared, would this contract still be identifiable in the harness at the pinned revision?**
- Only harness-defined contracts passing this test qualify as native, including internal state and file formats.
- Record native operations, parameters, events and responses with authoritative sources, distinct invocations and independently versioned artifact identifiers.
- Derived bindings expose operations absent from the harness or conveniences over independently exposed native operations.
- Each binding has exactly one [catalog](catalog) declaration, which determines its classification independently of the access mechanism.

## Invariants

| Invariant | Scope | Litmus test |
|---|---|---|
| <a id="fidelity"></a>**Fidelity** | Native result | Can callers reconstruct the result without querying the harness again? |
| <a id="transparency"></a>**Transparency** | All bindings during execution | Does harnctl change native behavior beyond the requested effects? |
| <a id="cleanup"></a>**Cleanup** | All bindings after completion, disconnect or abnormal termination | Does any unintended residue remain? |

- Native bindings must preserve source identity, records, fields, ordering, multiplicity, identifiers, relationships, pagination, truncation and completion or error semantics.
- Each reduction must be explicit, verifiable and required by a caller-selected filter, sensitive-data protection or a resource limit.
- Exclude credentials, secrets, hidden reasoning and private prompt dumps while preserving harness access protections.
- The result must identify any unavoidable omissions or changes in meaning.
- Preserve the original interactive client and unrelated behavior in concurrent sessions until temporary controls expire, including after handoff.

## Compatibility and availability

- Builds and verification use the same rolling CLI revision and platform per harness, with separate pins for independent packages.
- Each interface declares which pinned revision it requires or explicitly opts out of revision checks.
- Report `available: null` when a runtime prerequisite cannot be evaluated and no known condition rules out the binding.

## Verification

| Subject | Check |
|---|---|
| Catalog | [Validation](tools/catalog.py) rejects unknown, duplicate, shadowed or malformed declarations. |
| Native bindings | [Conformance](verification/conformance) checks [fidelity](#fidelity) against the pinned harness. |
| Derived bindings | [Binding tests](verification/bindings) cover every derived ID. |
| Residue | [Cleanup checks](verification/cleanup) cover native and derived bindings. |
| Transparency | [Transparency checks](verification/transparency) compare matched direct and harnctl runs. |

- Verify each applicable invariant independently for every binding.
- Bindings may share implementations and checks.
- Credit only the bindings and invariants explicitly exercised and verified in the tested interface and execution mode.
- Setup calls earn no credit across interfaces.
- [Coverage](tools/surface.py) compares native bindings with the non-TUI native catalog by harness and interface.
- Conformance counts observed events separately from bindings.
- Conformance and derived binding results reflect the selected checks.
- For cleanup and transparency, any failed check means failure. Verification requires at least one check and all applicable checks passing in one run. Otherwise the binding remains unverified.

### Context

- Distinguish context offered, delivered to the model and explicitly used.
- Marker recovery provides indirect evidence of delivery.
