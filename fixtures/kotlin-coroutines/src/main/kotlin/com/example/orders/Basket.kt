package com.example.orders

// Kotlin values and steps for the debugger: a breakpoint in `checkOut` shows `failed` as a
// failed Result, `discount` as a lazy delegate and `saved` as a value class; Step Into on the
// `let` line enters its lambda, not the standard library.

@JvmInline
value class Cents(val amount: Long)

data class Item(val name: String, val price: Int)

class Basket(val items: List<Item>) {
    val owner = "ada"
    val total: Int get() = items.sumOf { it.price }
}

fun checkOut(basket: Basket): Int {
    val prices = basket.items.map { it.price }
    val failed = runCatching<Int> { error("out of stock") }
    val discount by lazy { prices.size * 5 }
    val saved: Cents? = Cents(250)
    val boxedSuccess: Result<Int>? = Result.success(7)
    val boxedFailure: Result<Int>? = failed
    val owner = basket.owner
    val label = owner.let { // Step Into: the lambda below
        it.uppercase() + ":" + prices.size // the lambda of `let`
    }
    println("$label $failed $saved $boxedSuccess $boxedFailure ${discount}") // checkOut: done
    return prices.sum() - discount
}

fun main() {
    val basket = Basket(listOf(Item("apple", 3), Item("pear", 4), Item("plum", 5)))
    println("READY")
    while (true) {
        checkOut(basket)
        Thread.sleep(50)
    }
}
