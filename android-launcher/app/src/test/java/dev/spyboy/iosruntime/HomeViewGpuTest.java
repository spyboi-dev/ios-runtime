package dev.spyboy.iosruntime;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertTrue;

import android.content.Context;
import android.graphics.Rect;
import android.view.View;
import android.view.ViewGroup;
import android.widget.TextView;

import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.RuntimeEnvironment;
import org.robolectric.annotation.Config;

import java.util.List;

@RunWith(RobolectricTestRunner.class)
@Config(sdk = 34)
public class HomeViewGpuTest {

    private static class Listener implements HomeView.Listener {
        boolean rechecked;

        @Override
        public void onLaunch(HomeView.Item item, Rect iconBounds) {
        }

        @Override
        public void onInstall() {
        }

        @Override
        public void onSettings() {
        }

        @Override
        public void onRemove(HomeView.Item item) {
        }

        @Override
        public void onOrderChanged(List<String> gridIds, List<String> dockIds) {
        }

        @Override
        public void onGpuRecheck() {
            rechecked = true;
        }
    }

    private static TextView findText(View root, String text) {
        if (root instanceof TextView
                && text.contentEquals(((TextView) root).getText())) {
            return (TextView) root;
        }
        if (root instanceof ViewGroup) {
            ViewGroup group = (ViewGroup) root;
            for (int i = 0; i < group.getChildCount(); i++) {
                TextView hit = findText(group.getChildAt(i), text);
                if (hit != null) {
                    return hit;
                }
            }
        }
        return null;
    }

    private static View findByDescription(View root, String description) {
        if (description.equals(String.valueOf(root.getContentDescription()))) {
            return root;
        }
        if (root instanceof ViewGroup) {
            ViewGroup group = (ViewGroup) root;
            for (int i = 0; i < group.getChildCount(); i++) {
                View hit = findByDescription(group.getChildAt(i), description);
                if (hit != null) {
                    return hit;
                }
            }
        }
        return null;
    }

    @Test
    public void gpuCardShowsVerdictAndRechecksOnTap() {
        Context context = RuntimeEnvironment.getApplication();
        Listener listener = new Listener();
        HomeView home = new HomeView(context, listener);

        // Before any check lands the card says so plainly.
        assertNotNull(findText(home, "GPU check unavailable"));

        home.setGpuResult(GpuCheck.parse(
                "device=Adreno 830;vulkan=1.3;d32=1;verdict=ready"));
        assertNotNull(findText(home, "GPU ready for Metal apps"));

        home.setGpuResult(GpuCheck.parse(
                "device=Mali-G720;vulkan=1.3;d32=0;verdict=limited"));
        assertNotNull(findText(home, "GPU limited: Metal apps use CPU rendering"));

        View card = findByDescription(home,
                "GPU limited: Metal apps use CPU rendering. "
                        + "Mali-G720 · Vulkan 1.3");
        assertNotNull(card);
        assertTrue(card.performClick());
        assertEquals(true, listener.rechecked);
    }

    @Test
    public void gpuCardDetailLineNamesDeviceDepthTierAndMissing() {
        Context context = RuntimeEnvironment.getApplication();
        HomeView home = new HomeView(context, new Listener());
        home.setGpuResult(GpuCheck.parse(
                "device=Adreno 618;vulkan=1.1;d32=1;verdict=ready;"
                        + "depth=D32_SFLOAT;"
                        + "floor=small:shaderOutputLayer,shaderOutputViewportIndex;"
                        + "tier=small;driver=system;timing=untimed"));
        assertNotNull(findText(home, "GPU ready for Metal apps"));
        assertNotNull(findText(home,
                "Adreno 618 · Vulkan 1.1 · depth D32_SFLOAT · tier small"
                        + " · missing shaderOutputLayer,shaderOutputViewportIndex"));
    }
}
