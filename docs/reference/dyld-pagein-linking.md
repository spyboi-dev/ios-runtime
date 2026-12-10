# dyld page-in linking — reference notes

Checked 2026-12-10 at
[blog.chess-set.eu: dyld as a signing oracle](https://blog.chess-set.eu/en/posts/dyld-signing-oracle/),
a from-scratch study of dyld4's page-in linking and chained fixups
validated on real hardware (iPhone 14, iOS 18.5). Behavior oracle;
the article's exploit framing is not adopted, only the loader
semantics it documents. Apple dyld is open source
(apple-oss-distributions/dyld) for cross-checking.

## Semantics that transfer

Page-in linking defers chained-fixup application per page: instead of
walking every fixup chain at load time, dyld applies a page's fixups
when the page is first mapped/touched (`dyld4::fixupPage64`). The
branch is gated:

```
pageInLinkingMode && hasChainedFixups
  && bindTargets.count() < threshold   // 100,000 pre-26.3, 64,000 after
  && !hasFuncVarFixups
```

Points for our loader (launch speed is a named gap; our fixups run
eagerly at load):

1. **Defer per page, not per image.** The unit of deferral is the
   `__DATA` page: `page_start` in the fixup metadata names the first
   chain entry on the page, `next` (stride units) walks the rest.
   Pages never touched before `main` cost nothing at launch.
2. **Gate it.** Page-in linking is refused when bind-target count
   exceeds a threshold or func-var fixups exist — eager application
   wins when most pages will be touched immediately anyway. Our
   gate should be measured on our fixtures, not copied: start from
   the same shape (chained fixups present, bind count under a
   threshold, no func-var fixups) and tune.
3. **Bounds-check every write location.** The study's crash proof
   (`page_start=0x3FF8`, `next=0x800` writing outside the page) is a
   loader-robustness lesson: `write_location = segment + page_start
   + next * stride` must be validated against the segment and page
   bounds before each write, with a typed load refusal on violation,
   never a host fault. Our eager path needs the same check; the lazy
   path makes it load-bearing because the fault would otherwise
   surface inside guest execution.
4. **PAC interaction.** On arm64e, bind entries in
   `DYLD_CHAINED_PTR_ARM64E_USERLAND24` are written already signed
   (`pacia`) at fixup time. Deferring fixups defers signing; the
   `verify/arm64e-pac` slice's sign-before-indirect-call rule must
   hold for lazily fixed pages too — a page fixed on first touch
   must present signed pointers before any guest read of the slot
   completes.

Adopted as slice `verify/pagein-linking`: per-page deferred chained
fixups behind the gate above, bounds-checked writes, and a launch
probe comparing eager vs lazy time-to-main on a fixture with many
bind targets across many pages, most untouched before main.
