package ai.openidea.jvminspect;

import com.sun.jdi.IncompatibleThreadStateException;
import com.sun.jdi.ObjectReference;
import com.sun.jdi.ThreadReference;
import com.sun.jdi.VirtualMachine;

/** DAP's threadId in java-debug is the underlying JDI thread's uniqueID. */
final class ThreadControl {
    private ThreadControl() {}

    static long command(VirtualMachine vm, long id, String operation) throws IncompatibleThreadStateException {
        for (ThreadReference thread : vm.allThreads()) {
            if (thread.uniqueID() != id) continue;
            switch (operation) {
                case "freeze" -> thread.suspend();
                // java-debug's continue drains every suspend count. Keep one for Freeze
                // when the user continues a breakpoint on that very thread.
                case "continueFrozen" -> {
                    if (thread.suspendCount() > 1) thread.resume();
                }
                case "thaw" -> {
                    if (thread.isSuspended()) thread.resume();
                }
                case "receiver" -> {
                    ObjectReference self = thread.frame(0).thisObject();
                    return self == null ? 0 : self.uniqueID();
                }
                default -> throw new IllegalArgumentException("unknown thread command");
            }
            return id;
        }
        return 0; // thread has already exited
    }
}
