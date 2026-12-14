package ai.openidea.jvminspect;

import com.sun.jdi.Bootstrap;
import com.sun.jdi.LongValue;
import com.sun.jdi.ReferenceType;
import com.sun.jdi.ThreadReference;
import com.sun.jdi.VirtualMachine;

/** Run with the jdk.jdi module. The two counters execute the same line on distinct instances. */
public final class ThreadControlTest {
    public static final class Worker extends Thread {
        static volatile long a, b;

        public Worker(String name) {
            super(name);
        }

        @Override public void run() {
            boolean first = getName().equals("worker-1");
            for (;;) {
                if (first) ++a; else ++b;
            }
        }

        public static void main(String[] args) {
            new Worker("worker-1").start();
            new Worker("worker-2").start();
        }
    }

    private static long counter(ReferenceType worker, String field) {
        return ((LongValue) worker.getValue(worker.fieldByName(field))).value();
    }

    public static void main(String[] args) throws Exception {
        var connector = Bootstrap.virtualMachineManager().defaultConnector();
        var options = connector.defaultArguments();
        options.get("main").setValue(Worker.class.getName());
        options.get("options").setValue("-cp \"" + System.getProperty("java.class.path") + "\"");
        VirtualMachine vm = connector.launch(options);
        try {
            vm.resume();
            for (int attempt = 0; attempt < 200; attempt++) {
                Thread.sleep(25);
                var classes = vm.classesByName(Worker.class.getName());
                if (classes.isEmpty() || !classes.get(0).isInitialized()) continue;
                ReferenceType worker = classes.get(0);
                if (counter(worker, "a") == 0 || counter(worker, "b") == 0) continue;
                ThreadReference first = vm.allThreads().stream().filter(t -> t.name().equals("worker-1")).findFirst().orElseThrow();
                long id = first.uniqueID();
                vm.suspend();
                ThreadControl.command(vm, id, "freeze");
                for (ThreadReference t : vm.allThreads()) {
                    if (!t.name().startsWith("worker-")) continue;
                    long receiver = ThreadControl.command(vm, t.uniqueID(), "receiver");
                    if (receiver != t.uniqueID()) throw new AssertionError("wrong receiver");
                }
                vm.resume();
                long a = counter(worker, "a"), b = counter(worker, "b");
                Thread.sleep(100);
                if (counter(worker, "a") != a || counter(worker, "b") == b) throw new AssertionError("freeze");
                ThreadControl.command(vm, id, "thaw");
                Thread.sleep(100);
                if (counter(worker, "a") == a) throw new AssertionError("thaw");
                if (ThreadControl.command(vm, -1, "thaw") != 0) throw new AssertionError("thread exited");
                System.out.println("ThreadControlTest passed");
                return;
            }
            throw new AssertionError("workers failed to start");
        } finally {
            vm.process().destroyForcibly().waitFor();
        }
    }
}
