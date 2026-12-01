	.text
	.globl _b_value
_b_value:
	stp x29, x30, [sp, #-16]!
	mov x29, sp
	adrp x16, _a_value@GOTPAGE
	ldr x16, [x16, _a_value@GOTPAGEOFF]
	blr x16
	add x0, x0, #20
	ldp x29, x30, [sp], #16
	ret
