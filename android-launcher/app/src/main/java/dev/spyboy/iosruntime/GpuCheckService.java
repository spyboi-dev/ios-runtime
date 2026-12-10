package dev.spyboy.iosruntime;

import android.app.Service;
import android.content.Intent;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.IBinder;
import android.os.Message;
import android.os.Messenger;
import android.os.RemoteException;

/**
 * Sacrificial process for the native GPU capability query.
 *
 * The query creates a real Vulkan device; a driver fault
 * inside it kills the calling process. Running it here, in
 * the {@code :gpucheck} process, keeps a bad driver from
 * taking the launcher down at startup: the main process
 * sees a disconnect or a timeout and reports the GPU check
 * as unavailable instead.
 */
public class GpuCheckService extends Service {

    public static final int MSG_QUERY = 1;
    public static final int MSG_RESULT = 2;
    public static final String KEY_RAW = "raw";

    private HandlerThread thread;
    private Messenger messenger;

    @Override
    public void onCreate() {
        super.onCreate();
        thread = new HandlerThread("gpucheck-query");
        thread.start();
        Handler handler = new Handler(thread.getLooper()) {
            @Override
            public void handleMessage(Message msg) {
                if (msg.what != MSG_QUERY || msg.replyTo == null) {
                    return;
                }
                String raw = GpuCheck.callNative();
                Message reply = Message.obtain(null, MSG_RESULT);
                Bundle data = new Bundle();
                data.putString(KEY_RAW, raw == null ? "" : raw);
                reply.setData(data);
                try {
                    msg.replyTo.send(reply);
                } catch (RemoteException ignored) {
                    // The caller went away; nothing to answer.
                }
            }
        };
        messenger = new Messenger(handler);
    }

    @Override
    public IBinder onBind(Intent intent) {
        return messenger.getBinder();
    }

    @Override
    public void onDestroy() {
        if (thread != null) {
            thread.quitSafely();
            thread = null;
        }
        super.onDestroy();
    }
}
