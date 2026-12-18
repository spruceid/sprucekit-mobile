package com.spruceid.mobile.sdk.ble

/** A [PreSessionGuard.Scheduler] that runs scheduled tasks when the test moves time forward. */
internal class FakeScheduler : PreSessionGuard.Scheduler {
    private class Task(val at: Long, val run: () -> Unit) {
        var canceled = false
    }

    private var now = 0L
    private val tasks = mutableListOf<Task>()
    var scheduled = 0

    override fun schedule(delayMs: Long, task: () -> Unit): PreSessionGuard.Cancellable {
        val scheduledTask = Task(now + delayMs, task)
        tasks += scheduledTask
        scheduled += 1
        return PreSessionGuard.Cancellable { scheduledTask.canceled = true }
    }

    fun advanceBy(ms: Long) {
        now += ms
        val due = tasks.filter { it.at <= now }
        tasks.removeAll(due)
        due.filterNot { it.canceled }.forEach { it.run() }
    }
}
