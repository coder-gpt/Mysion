package dev.mysion.app;

import android.content.ContentResolver;
import android.content.ContentValues;
import android.content.Intent;
import android.database.Cursor;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Canvas;
import android.graphics.Matrix;
import android.graphics.Rect;
import android.media.ExifInterface;
import android.media.MediaMetadataRetriever;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.provider.MediaStore;
import android.provider.OpenableColumns;
import android.view.View;
import android.view.Window;

import androidx.activity.result.ActivityResultLauncher;
import androidx.activity.result.contract.ActivityResultContracts;
import androidx.core.content.FileProvider;
import androidx.core.view.ViewCompat;
import androidx.core.view.WindowCompat;
import androidx.core.view.WindowInsetsCompat;
import androidx.core.view.WindowInsetsControllerCompat;

import com.google.androidgamesdk.GameActivity;

import org.json.JSONObject;

import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.List;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * Thin shell: all UI is drawn by egui from Rust (libmysion.so). Runs full screen (immersive).
 * The Rust side calls the public methods below over JNI (see src/platform.rs).
 */
public class MainActivity extends GameActivity {
    static {
        System.loadLibrary("mysion");
    }

    private final ExecutorService io = Executors.newSingleThreadExecutor();

    private final ActivityResultLauncher<String[]> picker =
            registerForActivityResult(new ActivityResultContracts.OpenMultipleDocuments(), this::onPicked);

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        // Draw edge to edge; the app lifts its own composer above the keyboard (getImeHeight).
        WindowCompat.setDecorFitsSystemWindows(getWindow(), false);
        enterImmersive();
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus) {
            enterImmersive(); // bars come back after the keyboard / a swipe; hide them again
        }
    }

    /** Hide the status and navigation bars. A swipe from the edge shows them briefly. */
    private void enterImmersive() {
        Window window = getWindow();
        WindowInsetsControllerCompat controller =
                WindowCompat.getInsetsController(window, window.getDecorView());
        controller.setSystemBarsBehavior(
                WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
        controller.hide(WindowInsetsCompat.Type.systemBars());
    }

    // ------------------------------------------------------------------------------------------
    // Keyboard
    // ------------------------------------------------------------------------------------------

    /** Height of the on-screen keyboard in pixels (0 when hidden). */
    public int getImeHeight() {
        View decor = getWindow().getDecorView();
        if (Build.VERSION.SDK_INT >= 30) {
            WindowInsetsCompat w = ViewCompat.getRootWindowInsets(decor);
            if (w != null && w.isVisible(WindowInsetsCompat.Type.ime())) {
                return Math.max(0, w.getInsets(WindowInsetsCompat.Type.ime()).bottom);
            }
            return 0;
        }
        Rect r = new Rect();
        decor.getWindowVisibleDisplayFrame(r);
        int h = decor.getRootView().getHeight() - r.bottom;
        return h > decor.getRootView().getHeight() / 6 ? h : 0;
    }

    // ------------------------------------------------------------------------------------------
    // Clipboard and app updates
    // ------------------------------------------------------------------------------------------

    /** True in the Google Play flavor: no self-updating there (Play updates the app). */
    public boolean isStoreBuild() {
        return BuildConfig.STORE;
    }

    public void copyText(String text) {
        runOnUiThread(() -> {
            android.content.ClipboardManager cm =
                    (android.content.ClipboardManager) getSystemService(CLIPBOARD_SERVICE);
            if (cm != null) {
                cm.setPrimaryClip(android.content.ClipData.newPlainText("Mysion", text));
            }
        });
    }

    /**
     * Hand a downloaded APK to the system installer. Returns false when the user first has to
     * allow installs from Mysion (the settings page is opened for them).
     */
    public boolean installApk(String path) {
        try {
            if (Build.VERSION.SDK_INT >= 26 && !getPackageManager().canRequestPackageInstalls()) {
                Intent s = new Intent(android.provider.Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                        Uri.parse("package:" + getPackageName()));
                s.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                startActivity(s);
                return false;
            }
            Uri uri = FileProvider.getUriForFile(this, getPackageName() + ".files", new File(path));
            Intent i = new Intent(Intent.ACTION_VIEW);
            i.setDataAndType(uri, "application/vnd.android.package-archive");
            i.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_ACTIVITY_NEW_TASK);
            startActivity(i);
            return true;
        } catch (Exception e) {
            return false;
        }
    }

    // ------------------------------------------------------------------------------------------
    // Attachments
    // ------------------------------------------------------------------------------------------

    public void pickFiles() {
        runOnUiThread(() -> picker.launch(new String[]{"image/*", "video/*", "application/*", "text/*"}));
    }

    private void onPicked(List<Uri> uris) {
        if (uris == null || uris.isEmpty()) {
            return;
        }
        io.execute(() -> {
            for (Uri uri : uris) {
                try {
                    importOne(uri);
                } catch (Throwable t) {
                    // skip files that can't be read
                }
            }
        });
    }

    private File mediaDir() {
        File d = new File(getFilesDir(), "media");
        d.mkdirs();
        return d;
    }

    private static void writeAtomic(File f, String text) throws Exception {
        File tmp = new File(f.getParentFile(), f.getName() + ".tmp");
        try (OutputStream o = new FileOutputStream(tmp)) {
            o.write(text.getBytes("UTF-8"));
        }
        if (!tmp.renameTo(f)) {
            throw new Exception("rename failed");
        }
    }

    private void importOne(Uri uri) throws Exception {
        ContentResolver cr = getContentResolver();
        String name = "file";
        try (Cursor c = cr.query(uri, null, null, null, null)) {
            if (c != null && c.moveToFirst()) {
                int i = c.getColumnIndex(OpenableColumns.DISPLAY_NAME);
                if (i >= 0 && c.getString(i) != null) {
                    name = c.getString(i);
                }
            }
        }
        String mime = cr.getType(uri);
        if (mime == null) {
            mime = "application/octet-stream";
        }
        String stamp = String.valueOf(System.currentTimeMillis()) + "_" + (int) (Math.random() * 1000);
        String kind;
        File out;
        String thumb = "";
        if (mime.startsWith("image/")) {
            kind = "image";
            out = new File(mediaDir(), "att_" + stamp + ".jpg");
            importImage(uri, out);
            name = baseName(name) + ".jpg";
            mime = "image/jpeg";
        } else if (mime.startsWith("video/")) {
            kind = "video";
            String ext = name.contains(".") ? name.substring(name.lastIndexOf('.')) : ".mp4";
            out = new File(mediaDir(), "att_" + stamp + ext);
            copy(uri, out);
            File sheet = new File(mediaDir(), "att_" + stamp + "_sheet.jpg");
            if (makeThumb(out, sheet, 4)) {
                thumb = sheet.getAbsolutePath();
            }
        } else {
            kind = "doc";
            String ext = name.contains(".") ? name.substring(name.lastIndexOf('.')) : "";
            out = new File(mediaDir(), "att_" + stamp + ext);
            copy(uri, out);
        }
        JSONObject j = new JSONObject();
        j.put("kind", kind);
        j.put("path", out.getAbsolutePath());
        j.put("name", name);
        j.put("mime", mime);
        j.put("thumb", thumb);
        File inbox = new File(getFilesDir(), "inbox");
        inbox.mkdirs();
        File meta = new File(inbox, stamp + ".json");
        File tmp = new File(inbox, stamp + ".tmp");
        try (OutputStream o = new FileOutputStream(tmp)) {
            o.write(j.toString().getBytes("UTF-8"));
        }
        tmp.renameTo(meta);
    }

    private static String baseName(String n) {
        int i = n.lastIndexOf('.');
        return i > 0 ? n.substring(0, i) : n;
    }

    private void copy(Uri uri, File out) throws Exception {
        try (InputStream in = getContentResolver().openInputStream(uri); OutputStream o = new FileOutputStream(out)) {
            byte[] buf = new byte[64 * 1024];
            int n;
            while ((n = in.read(buf)) > 0) {
                o.write(buf, 0, n);
            }
        }
    }

    /** Decode, shrink to at most 2048 px, apply EXIF rotation, save as JPEG. */
    private void importImage(Uri uri, File out) throws Exception {
        BitmapFactory.Options bounds = new BitmapFactory.Options();
        bounds.inJustDecodeBounds = true;
        try (InputStream in = getContentResolver().openInputStream(uri)) {
            BitmapFactory.decodeStream(in, null, bounds);
        }
        int sample = 1;
        while (Math.max(bounds.outWidth, bounds.outHeight) / sample > 4096) {
            sample *= 2;
        }
        BitmapFactory.Options o = new BitmapFactory.Options();
        o.inSampleSize = sample;
        Bitmap bmp;
        try (InputStream in = getContentResolver().openInputStream(uri)) {
            bmp = BitmapFactory.decodeStream(in, null, o);
        }
        if (bmp == null) {
            throw new Exception("not an image");
        }
        int rotation = 0;
        try (InputStream in = getContentResolver().openInputStream(uri)) {
            int ori = new ExifInterface(in).getAttributeInt(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_NORMAL);
            if (ori == ExifInterface.ORIENTATION_ROTATE_90) rotation = 90;
            else if (ori == ExifInterface.ORIENTATION_ROTATE_180) rotation = 180;
            else if (ori == ExifInterface.ORIENTATION_ROTATE_270) rotation = 270;
        } catch (Throwable ignored) {
        }
        float scale = Math.min(1f, 2048f / Math.max(bmp.getWidth(), bmp.getHeight()));
        Matrix m = new Matrix();
        m.postScale(scale, scale);
        if (rotation != 0) {
            m.postRotate(rotation);
        }
        Bitmap fin = Bitmap.createBitmap(bmp, 0, 0, bmp.getWidth(), bmp.getHeight(), m, true);
        try (OutputStream os = new FileOutputStream(out)) {
            fin.compress(Bitmap.CompressFormat.JPEG, 88, os);
        }
    }

    /** Save `frames` evenly spaced frames of a video as one picture (1 = a single frame, 4 = 2x2 sheet). */
    private boolean makeThumb(File video, File out, int frames) {
        MediaMetadataRetriever r = new MediaMetadataRetriever();
        try {
            r.setDataSource(video.getAbsolutePath());
            String d = r.extractMetadata(MediaMetadataRetriever.METADATA_KEY_DURATION);
            long durUs = (d == null ? 0 : Long.parseLong(d)) * 1000L;
            int cols = frames == 1 ? 1 : 2;
            int tile = frames == 1 ? 640 : 512;
            Bitmap sheet = null;
            Canvas canvas = null;
            int tileH = 0;
            for (int i = 0; i < frames; i++) {
                long t = frames == 1 ? durUs / 2 : (long) (durUs * (i + 0.5) / frames);
                Bitmap f = r.getFrameAtTime(t, MediaMetadataRetriever.OPTION_CLOSEST_SYNC);
                if (f == null) {
                    continue;
                }
                if (sheet == null) {
                    tileH = Math.max(1, f.getHeight() * tile / f.getWidth());
                    int rows = (frames + cols - 1) / cols;
                    sheet = Bitmap.createBitmap(tile * cols, tileH * rows, Bitmap.Config.ARGB_8888);
                    canvas = new Canvas(sheet);
                    canvas.drawColor(0xFF000000);
                }
                Bitmap s = Bitmap.createScaledBitmap(f, tile, tileH, true);
                canvas.drawBitmap(s, (i % cols) * tile, (i / cols) * tileH, null);
            }
            if (sheet == null) {
                return false;
            }
            try (OutputStream os = new FileOutputStream(out)) {
                sheet.compress(Bitmap.CompressFormat.JPEG, 82, os);
            }
            return true;
        } catch (Throwable t) {
            return false;
        } finally {
            try {
                r.release();
            } catch (Throwable ignored) {
            }
        }
    }

    /** Preview picture for a generated video; returns its path or "". */
    public String videoThumb(String path) {
        File out = new File(path + ".jpg");
        return makeThumb(new File(path), out, 1) ? out.getAbsolutePath() : "";
    }

    // ------------------------------------------------------------------------------------------
    // Viewing and saving media
    // ------------------------------------------------------------------------------------------

    public void openMedia(String path, String mime) {
        runOnUiThread(() -> {
            try {
                Uri uri = FileProvider.getUriForFile(this, getPackageName() + ".files", new File(path));
                Intent i = new Intent(Intent.ACTION_VIEW);
                i.setDataAndType(uri, mime == null || mime.isEmpty() ? "*/*" : mime);
                i.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
                startActivity(i);
            } catch (Exception ignored) {
            }
        });
    }

    /** Copy a picture or video into the gallery (Android 10+). */
    public boolean saveToGallery(String path, String mime) {
        if (Build.VERSION.SDK_INT < 29) {
            return false;
        }
        try {
            boolean video = mime != null && mime.startsWith("video/");
            ContentValues v = new ContentValues();
            File src = new File(path);
            v.put(MediaStore.MediaColumns.DISPLAY_NAME, "Mysion_" + System.currentTimeMillis() + "_" + src.getName());
            v.put(MediaStore.MediaColumns.MIME_TYPE, mime);
            v.put(MediaStore.MediaColumns.RELATIVE_PATH, (video ? "Movies" : "Pictures") + "/Mysion");
            Uri dest = getContentResolver().insert(
                    video ? MediaStore.Video.Media.EXTERNAL_CONTENT_URI : MediaStore.Images.Media.EXTERNAL_CONTENT_URI, v);
            if (dest == null) {
                return false;
            }
            try (InputStream in = new java.io.FileInputStream(src); OutputStream o = getContentResolver().openOutputStream(dest)) {
                byte[] buf = new byte[64 * 1024];
                int n;
                while ((n = in.read(buf)) > 0) {
                    o.write(buf, 0, n);
                }
            }
            return true;
        } catch (Exception e) {
            return false;
        }
    }
}
