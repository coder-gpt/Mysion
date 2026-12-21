package dev.mysion.app;

import com.google.androidgamesdk.GameActivity;

/** Thin shell: all UI is drawn by egui from Rust (libmysion.so). */
public class MainActivity extends GameActivity {
    static {
        System.loadLibrary("mysion");
    }
}
