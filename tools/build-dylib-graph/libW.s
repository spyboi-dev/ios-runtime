	.text
	// Returns 42 when the weak-present symbol bound to a real
	// address and the weak-missing symbol bound to 0; 0 otherwise.
	.globl _w_check
_w_check:
	stp x29, x30, [sp, #-16]!
	mov x29, sp
	adrp x16, _a_value@GOTPAGE
	ldr x16, [x16, _a_value@GOTPAGEOFF]
	adrp x17, _missing_fn@GOTPAGE
	ldr x17, [x17, _missing_fn@GOTPAGEOFF]
	mov x0, #0
	cmp x17, #0
	b.ne .Ldone
	cmp x16, #0
	b.eq .Ldone
	mov x0, #42
.Ldone:
	ldp x29, x30, [sp], #16
	ret

	// Returns the bound address of the weak-missing symbol: 0
	// when it is absent, its runtime address when present.
	.globl _w_missing
_w_missing:
	adrp x16, _missing_fn@GOTPAGE
	ldr x16, [x16, _missing_fn@GOTPAGEOFF]
	mov x0, x16
	ret
