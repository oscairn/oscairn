// SPDX-License-Identifier: AGPL-3.0-or-later
package org.oscairn;

import android.app.NativeActivity;
import android.content.Intent;
import android.content.pm.ResolveInfo;
import android.os.Bundle;
import android.system.ErrnoException;
import android.system.Os;
import java.io.File;

/** Tells the native side where things are before it loads: HOME (the app's private files) and the plugin folders. */
public class MainActivity extends NativeActivity {
    @Override
    protected void onCreate(Bundle savedInstanceState) {
        String own = getApplicationInfo() != null ? getApplicationInfo().nativeLibraryDir : null;
        StringBuilder plugins = new StringBuilder(own != null ? own : "");
        for (ResolveInfo companion : getPackageManager().queryBroadcastReceivers(new Intent("org.oscairn.action.CLAP_PLUGINS"), 0)) {
            if (companion.activityInfo == null || companion.activityInfo.applicationInfo == null) continue;
            String dir = companion.activityInfo.applicationInfo.nativeLibraryDir;
            if (dir == null || dir.isEmpty()) continue;
            if (plugins.length() > 0) plugins.append(File.pathSeparator);
            plugins.append(dir);
        }
        try {
            Os.setenv("HOME", getFilesDir().getAbsolutePath(), true);
            Os.setenv("OSCAIRN_NATIVE_LIB_DIR", plugins.toString(), true);
        } catch (ErrnoException e) {
            throw new RuntimeException(e);
        }
        super.onCreate(savedInstanceState);
    }
}
