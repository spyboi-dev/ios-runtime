	.text
	.globl _e_value
_e_value:
	stp x29, x30, [sp, #-16]!
	mov x29, sp
	adrp x16, _d_value@GOTPAGE
	ldr x16, [x16, _d_value@GOTPAGEOFF]
	blr x16
	add x0, x0, #50
	ldp x29, x30, [sp], #16
	ret
